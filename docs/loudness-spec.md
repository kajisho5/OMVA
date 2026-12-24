# OMVA loudness Component Specification (Stage 3, First Component) v0.5 Draft

Created 2026-12-05. Revised 2026-12-07 (v0.2) and 2026-12-23 (v0.3, v0.4, v0.5). Prerequisite: the implementation specification for loudness, the first component of Stage 3, "Measure and Adjust," in §4 of the overall design v0.3 (video-editing-engine-overall-design.md). Prerequisites: the loudness entry for Stage 3 in §2 of the inventory (video-engine-tool-inventory.md), the actual CLI, report, and error classification of the existing components (probe / remux / cut / extract / join), the probe contract specification 0.3 (how a WAV file is read), and the OMVA Error Taxonomy Registry 0.5 (the authoritative source for error classification).

Status: Draft. The reference implementation loudness v0.1 has been implemented (completed 2026-12-06). v0.2 addressed the loudness-related points raised in the Fable review (2026-12-07); v0.3 corrects the second stage of the K-weighting filter (§3.2); v0.4 adds the exit check that compares every written sample (§5.2); v0.5 reads the file by the rules of the probe specification (§3.1, §7). The reference implementation follows all three. Any remaining discrepancies between the specification and the reference implementation are stated explicitly in §7.
## 1. Role and Responsibility

- Performs **measurement** and **normalization** of audio. In light of the principle of one component = one responsibility (overall design §2.1-2), the responsibility of loudness is limited to "actual measurement relating to loudness, and gain adjustment based on that actual measurement." Decoding, encoding, and reading/writing containers are not the responsibility of loudness
- The primary standards for measurement are **ITU-R BS.1770** (definition of K-weighting and gating) and **EBU R128 / EBU Tech 3342** (definition of LRA). The final basis for "correctness" is placed not in ffmpeg's loudnorm but in the text of the primary standards (overall design §8, "Independence of Semantics")
## 2. Measurement Items

| Item | Unit | Definition |
|---|---|---|
| Integrated Loudness | LUFS | Gated measurement per BS.1770. The procedure is fixed in §2.1 |
| True Peak | dBTP | Inter-sample peak by the method in §2.2 |
| Sample Peak | dBFS | The maximum value of the sample values themselves. Listed together with True Peak so that the difference is visible |
| LRA (Loudness Range) | LU | EBU Tech 3342. The procedure is fixed in §2.3 |
| Momentary / Short-term Loudness | LUFS | Only the maximum value is returned as an optional item (the time series itself is not returned. Outside the scope of v1) |

- Measurement of silent input (all samples are 0, or no blocks remain after gating): Integrated is treated as "cannot be measured," set as `integrated_lufs: null`, and the reason is noted alongside. -∞ is not returned as a numeric value. For input in which all samples are 0, all measurement items are set to null

### 2.1 Procedure for Measuring Integrated Loudness (BS.1770)

1. The K-weighting filter of §3.2 is applied to the sample sequence of each channel
2. The filtered sample sequence is divided into blocks of length 400ms with a hop of 100ms (75% overlap). The loudness of a block is computed from the channel-weighted (for both mono and stereo, each channel's weight is 1.0; LFE is not included among the target channels in v1) sum of mean squares z, as L = −0.691 + 10·log₁₀(z). If the input is shorter than 400ms, the entire input is treated as a single block
3. **Absolute gate**: only blocks whose loudness exceeds −70 LUFS are retained. If no blocks remain, the measurement is treated as unmeasurable
4. **Relative gate**: let Γa be the loudness computed from the average of z over the blocks that passed the absolute gate, and let the relative gate threshold be **Γr = Γa − 10 LU**. Integrated is computed as L = −0.691 + 10·log₁₀(z) from the average of z over the blocks that passed both the absolute gate and the relative gate

- The basis for the relative gate is "the loudness computed from the blocks that passed the absolute gate," not "the ungated value (the loudness computed from all blocks without gating)." On this point the wording of v0.1 diverged from BS.1770, and it was corrected in v0.2 to conform to the standard (the reference implementation was implemented according to the standard's procedure from the outset)

### 2.2 Method for Measuring True Peak

- For all channels, the maximum of the absolute value of the original samples and the interpolated values obtained by 4x oversampling is taken
- Interpolation is performed by windowed sinc interpolation. For each sample position n and phase p/4 (p = 1, 2, 3), the interpolated value is computed as y = Σ_{k=−15}^{16} x[n+k] · sinc(k − p/4) · w(k − p/4). sinc(t) = sin(πt)/(πt) (1 at t = 0), and w(t) = 0.42 − 0.5·cos(2π(t/32 + 0.5)) + 0.08·cos(4π(t/32 + 0.5)) (Blackman window). Samples outside the range are treated as 0. This method follows the guidance of BS.1770 Annex 2 (true-peak estimation by windowed sinc interpolation); by fixing the oversampling factor and interpolation filter in this specification, divergence in measured values across implementations is prevented
- The conformance tolerance (the upper bound on the difference from the reference method) is to be determined, with reference to the EBU Tech 3341 test signals, when the verification fixtures (§9-5) are prepared

### 2.3 Procedure for Measuring LRA (EBU Tech 3342)

1. From the K-weighted sample sequence, short-term loudness of length 3 seconds with a hop of 100ms is computed using the same formula as §2.1
2. An absolute gate (−70 LUFS) and a relative gate (Γa − 20 LU; Γa is the loudness computed from the blocks that passed the absolute gate in §2.1) are applied
3. For the distribution of the remaining short-term values, LRA is the difference between the 10th percentile and the 95th percentile. The percentile is computed by linear interpolation over the ascending-order values (position = (p/100)·(N−1), interpolated between the values at the two bounding positions). Since EBU Tech 3342 does not fix an interpolation method, this specification fixes it to this method
## 3. Input Interface (Connection with decode)

### 3.1 Accepted Input

- The format of the input is decided by §3 of the probe specification, and a WAV file is read by §7 there. Among other things, this means that chunks may be in any order, that long files (RF64, BW64) are read, and that a file whose sizes are not stated, as programs write it to a pipe, is measured to its end
- Input is limited to **PCM WAV files**. loudness does not accept compressed audio directly
  - Assumed main path: the output WAV of the base decode (decode: AAC-LC in MP4/M4A, MP3) is used as input. The contract of decode is defined by the separate Audio Decode Component Specification (separate document). loudness may trust that WAV as "actually measured PCM," but re-confirmation by an entry probe is not omitted (§5)
  - Accepted PCM formats (enumeration on the accepting side): WAV files whose format tag is 1 (PCM) and whose bit depth is 8 / 16 / 24 / 32. These correspond respectively to pcm_u8 / pcm_s16le / pcm_s24le / pcm_s32le in the codec_name that probe returns. WAVE_FORMAT_EXTENSIBLE (0xFFFE) files whose subformat is PCM are also accepted in the same way. **float WAV (format tag 3, or a subformat of float) is not accepted** (`unsupported_format`. This resolves the undecided item §9-3 of v0.1)
  - Conversion of sample values to f64: for pcm_u8, (byte value − 128) / 128; for pcm_s16le, value / 32768; for pcm_s24le, value / 8388608; for pcm_s32le, value / 2147483648
  - Sample rate: arbitrary. K-weighting filter coefficients are derived for each sample rate by the procedure in §3.2 (fixed coefficients for 48kHz are not reused). Verified sample rates are stated explicitly as test results
  - Channels: mono / stereo (1 to 2 channels) are accepted. **3 or more channels are rejected in v1** (`unsupported_format`. §7). 5.1ch can be measured if the BS.1770 channel weights are implemented, but it will not be called "supported" until verification fixtures are in place; the behavior for such input is fixed as "rejected" (expansion of the future scope of support is an undecided item, §9-2)
- Handling when non-WAV input such as MP4 or AAC is passed:
  - MP4/MOV and MP3 are rejected with `unsupported_format / decode_required` rather than being silently processed, and the message includes an instruction to run decode first (following the precedent of extract returning decode_required in response to a WAV output request)
  - All other formats are `unsupported_format / unsupported_format`, MP2 and MP1 included. If the format is one of the table in §3 of the probe specification (Ogg, FLAC, ADTS AAC, AIFF and others), `details.format` names it. Until v0.4 this was decode_required for some of them, but decode does not read them either

### 3.2 Derivation of K-weighting Filter Coefficients

- The K-weighting consists of a two-stage filter (stage 1: shelf, stage 2: RLB high-pass). The coefficients of each stage are derived for each sample rate fs by fixing the prototype constants in the analog domain and applying the bilinear transform (K = tan(π·f₀/fs), with pre-warping at f₀). The constants of stage 1 are f₀ = 1681.974450955533 Hz, G = 3.999843853973347 dB, Q = 0.7071752369554196. The constants of stage 2 are f₀ = 38.13547087602444 Hz, Q = 0.5003270373238773
- Coefficients of stage 1: with Vh = 10^(G/20), Vb = Vh^0.4996667741545416, a₀ = 1 + K/Q + K², b₀ = (Vh + Vb·K/Q + K²)/a₀, b₁ = 2(K² − Vh)/a₀, b₂ = (Vh − Vb·K/Q + K²)/a₀, a₁ = 2(K² − 1)/a₀, a₂ = (1 − K/Q + K²)/a₀
- Coefficients of stage 2: with a₀ = 1 + K/Q + K², and V = the value of a₀ at fs = 48 kHz (1.004994898714688), b₀ = V/a₀, b₁ = −2V/a₀, b₂ = V/a₀, a₁ = 2(K² − 1)/a₀, a₂ = (1 − K/Q + K²)/a₀
- At fs = 48 kHz these coefficients match Tables 1 and 2 of BS.1770 Annex 1 within the bounds of rounding. For stage 2 the table gives the numerator b₀ = 1, b₁ = −2, b₂ = 1, which is not divided by a₀. With it the stage has a passband gain of V (+0.043 dB), and the constant −0.691 of §2.1 presupposes that gain: a full-scale 997 Hz sine in one channel reads −3.01 LUFS
- BS.1770 gives coefficients for 48 kHz only and asks for coefficients at other sample rates that provide the same frequency response. The factor V/a₀ keeps the passband gain of stage 2 at V at every sample rate. What remains is the frequency warping of the bilinear transform, almost all of it in stage 1: the calculated difference from the 48 kHz response is at most 0.01 dB at sample rates of 32 kHz and above, and it grows below that (at most 0.03 dB at 22.05 kHz, 0.07 dB at 16 kHz, 0.29 dB at 8 kHz)
- libebur128 and ffmpeg's ebur128 filter use the same prototype constants but keep the numerator 1, −2, 1 at every sample rate, so that their passband gain is a₀ at the sample rate in use. At 48 kHz this is the same filter; by calculation they read about 0.02 LU lower than this definition at 96 kHz and about 0.02 LU higher at 32 kHz. Measured with ffmpeg 6.1.1, a full-scale 997 Hz sine in one channel reads −3.000, −3.016 and −3.030 LUFS at 32, 48 and 96 kHz
## 4. CLI and Operating Modes

```
loudness [--format json|xml|csv] <input.wav>
loudness [--format json|xml|csv] <input.wav> --output <out.wav> --target <LUFS> [--true-peak <dBTP>] [--overwrite]
```

- **Measurement Mode** (without `--output`): Only performs measurement; it must not rewrite or create any file whatsoever
- **Normalization Mode** (with `--output`): Measurement → gain calculation → application → output WAV writing → re-measurement and cross-check (§5). The gain is **linear gain only** (dynamic processing such as limiters and compressors is outside the scope of v1). The format and quantization of the output WAV are defined in §4.1
- Target values (`--target`, `--true-peak`) are accepted as declarations. Presets (EBU R128's -23 LUFS / -1 dBTP, ATSC A/85's -24, podcast's -16, etc.) are not baked into the engine. In accordance with the policy of overall design §6-6, delivery specifications are passed in from outside via an "interface that supplies specification data," and the loudness component itself merely receives target values as arguments
- The exit codes and the conventions for input/output are unified with those of the existing components: success is 0 / structured error is 1 (JSON to stderr) / a syntax error in arguments results in a usage display with 2

### 4.1 Argument Syntax and Usage Errors

- The value of an option is consumed as the value from the argument immediately following the option name. The `--name=value` form is not accepted (that argument is treated as an unknown option). If an option that takes a value (--format / --output / --target / --true-peak) is specified more than once, the last specification takes effect
- The conditions for a usage error (exit code 2, no structured error is returned) are limited to the following:
  1. There is no positional argument for the input
  2. There are two or more positional arguments
  3. There is an unknown option (an argument starting with `--` that is not defined)
  4. The value for an option that takes a value is missing (it is at the end of the argument list)
  5. The value of --format is none of json / xml / csv
- Syntax of the values for --target / --true-peak: the value must be interpretable as decimal notation (allowing a sign, a fractional part, and an exponent part) and must be a finite value. If the value cannot be interpreted as a number, or is not finite (inf / NaN), it is treated not as a usage error but as `invalid_argument / invalid_range` (exit code 1). This follows the distinction in registry §3.1 / §3.5 (malformed syntax is a usage error; a value out of range or uninterpretable is invalid_argument)
- Handling of option combinations:
  - If --output is absent and --target or --true-peak is present, this is treated as `invalid_argument / invalid_range`
  - If --output is present and --target is absent, this is treated as `invalid_argument / invalid_range` (regardless of whether --true-peak is present)
  - If the value of --true-peak is positive (> 0), this is treated as `invalid_argument / invalid_range`. 0 is allowed
  - No range restriction other than being finite is imposed on the value of --target
  - --overwrite is ignored when --output is absent (measurement mode)
## 5. Verification Design (Common Flow: Entry probe → Execution → Exit probe Cross-check)

### 5.1 Entry (Before Execution)

- The input is measured using an internal probe to confirm it is WAV/PCM, and sample_rate, channels, duration, and sample count are obtained
  - v1 does not provide a means for the caller to pass a "declaration" (expected value) as input (the v0.1 provision stating "if a declaration exists, it is cross-checked here" has been removed, because no means of supplying the declaration was defined, making it unimplementable. Whether this will be provided in the future is an open item, §9-7)
- In normalization mode, measurement is performed first, and the required gain and the predicted post-application True Peak are calculated. **Cost and reachability are returned before execution** (overall design §2.2-10):
  - If the input's Integrated cannot be measured, normalization is treated as unreachable, and `verification_failed / target_unreachable` is returned before execution; no output is created
  - If applying the gain required for the target Integrated would exceed the True Peak ceiling (the upper bound declared via --true-peak), the incompatibility is returned before execution as `verification_failed / target_unreachable`, and no output is created (provisionally adopted; the final behavior is an open item, §9-1)
  - If --true-peak is not specified, no pre-execution judgment of True Peak is made. The handling of sample clipping follows §5.4, and reachability is judged by the exit verification

### 5.2 Exit (After Execution, Normalization Mode)

- Writing and verification are performed via the temporary file described in §5.4; the output WAV is re-measured with an internal probe, and the following are cross-checked as `checks` (name / expected / actual / ok). The format is identical to that of existing components such as remux
  - `integrated_loudness`: expected = --target, actual = the re-measured value of the output. ok is |actual − expected| ≤ 0.1 LU
  - `true_peak`: expected = at or below the --true-peak ceiling, actual = the re-measured value of the output. ok is actual ≤ ceiling (this check is not created when --true-peak is not specified)
  - `sample_count`: expected = the sample count of the input, actual = the sample count of the output. ok is an exact match (linear gain does not change the sample count)
  - `sample_rate` / `channels`: must match between input and output
  - `mismatched_samples`: expected = 0, actual = the number of samples of the output that do not correspond to the input. ok is exactly 0. A stored sample s corresponds to the input sample x of the same frame and channel if |s − v| ≤ 0.501, where v is x × 10^(gain_dB/20) × 2^(b−1) limited to the range of the format (§5.4), and an 8-bit sample is counted from its middle value 128. Half a step is what rounding to the nearest integer can leave; the remaining 0.001 is a margin for the rounding of the product. A sample that exists on one side only does not correspond. The other checks are totals over the whole signal: swapped channels leave every one of them unchanged, and a shift by one sample or a single changed sample stays inside their tolerances
- The cross-check comparison is performed using **the re-measured f64 values themselves**, not the values rounded for report display. Rounding is applied only at the display stage (§6)
- Success is returned as `verified: true` only when all checks are ok. If even one check mismatches, no output is created (the temporary file is deleted and the existing output destination file is not changed; §5.4), and failure is returned as `verification_failed` (overall design §2.2-8, "outputs that fail verification are not left behind"). The code is `target_unreachable` when the target value was not reached (failure of the integrated_loudness check), and `mismatch`, the same as existing components, for any other cross-check mismatch
- If any of re-reading, re-parsing, or re-measuring the temporary file fails, such that the exit verification itself cannot be performed, this is treated as `verification_failed / probe_unavailable` (defined in §7)

### 5.3 Verification in Measurement Mode

- Because measurement mode does not create an output file, the cross-check of §5.2 is not performed. Instead, it is confirmed that the entry probe's measured values (sample_rate, channels, sample count) match the sample count actually read for measurement. If they mismatch, this is treated as `verification_failed / mismatch` (a partial measurement value is not silently returned)

### 5.4 Output WAV in Normalization Mode (Format, Quantization, Clipping)

- **Output format**: Identical to the input. The PCM bit depth (8 / 16 / 24 / 32), channel count, and sample rate are carried over from the input. The output WAV is written in canonical form (a 16-byte fmt chunk plus only a data chunk), and other chunks present in the input (metadata, etc.) are not carried over
- **Gain application**: Samples are multiplied by the gain (10^(gain_dB/20)) in the f64 linear domain
- **Quantization**: Dithering is not performed. Quantization multiplies by the scale for each format (8bit: ×128, 16bit: ×32768, 24bit: ×8388608, 32bit: ×2147483648) and converts to an integer by **rounding half away from zero**. For 8bit, +128 is added after rounding
- **Clipping**: Samples whose quantization result exceeds the representable range (signed: −2^(b−1) to 2^(b−1)−1; 8bit: 0 to 255) are truncated to the value at the edge of the range (hard clipping). Truncation is not silently treated as success; it is judged via the reachability of integrated_loudness at the exit re-measurement (§5.2). If the target is not reached due to truncation, failure is returned as `target_unreachable`, and no output is created. When --true-peak is specified, the pre-execution judgment of §5.1 takes effect first, so this path is not taken
- **Writing procedure (handling of files when verification fails)**: The output is first written to a new file in the folder of the output path, the temporary file. Its name is the output path, the process number and `.part`, with a counter if this name exists. An existing file is never overwritten or deleted for this (movie model specification, §5.6). Only when all of the exit verification checks in §5.2 are ok is the temporary file renamed to the output path to become the final artifact (the existing file is replaced at the moment of the rename). If verification fails, only the temporary file is deleted, and **the file that already existed at the output path is not changed at all**. This ensures that, regardless of whether --overwrite is specified, a user's existing file is never lost due to a verification failure
## 6. Report Format

- The format follows the existing components: `--format json|xml|csv`, with the report written to stdout on success, and numeric notation (duration to 6 decimal places, etc.) following the convention of the probe specification. The number of displayed digits for measured values is 2 decimal places for Integrated / True Peak / Sample Peak / Momentary and Short-term max values, and 1 decimal place for LRA (as per §5.2, matching judgments are made on the f64 value, not the displayed value)
- JSON skeleton (normalization mode):

```json
{
  "input": { "path": "...", "format_name": "wav", "sample_rate": 48000, "channels": 2, "samples": 480000, "duration": 10.000000 },
  "measurement": { "integrated_lufs": -23.04, "true_peak_dbtp": -1.20, "sample_peak_dbfs": -1.31, "lra_lu": 6.2, "momentary_max_lufs": -10.11, "shortterm_max_lufs": -12.34 },
  "target": { "integrated_lufs": -16.0, "true_peak_dbtp": -1.0 },
  "applied_gain_db": 7.04,
  "output": { "path": "...", "size": 960044 },
  "verified": true,
  "checks": [
    { "name": "integrated_loudness", "expected": "-16.0", "actual": "-16.03", "ok": true }
  ]
}
```

- `applied_gain_db` is returned as the gain computed with unrounded f64 values (target − the input's Integrated), rounded to the displayed digits
- In measurement mode, `target` / `applied_gain_db` / `output` / `checks` are not output, and only up through `measurement` is returned. For input whose Integrated cannot be measured, `integrated_lufs: null` is set, and the reason is noted alongside in `measurement.note` (§2). For input in which all samples are 0, every item in measurement is null
- For XML, the root element is the component name (`loudness`), and the same content is expressed through attributes and elements (the remux convention). For CSV, as with probe, a fixed column order without a header is used, with a row of `measurement, integrated_lufs, true_peak_dbtp, sample_peak_dbfs, lra_lu` as the basic form
## 7. Error Classification

The authoritative source for the classification system is the **OMVA Error Taxonomy Registry** (hereafter "the Registry"), and this section follows the format of Registry §6, consisting of two columns: (1) a list of referenced codes, and (2) codes newly defined in this specification. The Registry owns the meaning of each code; the occurrence conditions in this section are specializations of the Registry's definitions.

### (1) List of Referenced Codes (References from Registry 0.5 §4)

| category | code | Occurrence Condition in loudness |
|---|---|---|
| io_error | file_not_found | The input file does not exist |
| io_error | io_error | A read failure of the input that cannot be classified under another code (the path does not name a regular file, there is no permission, etc.) |
| io_error | output_exists | The output destination already exists and `--overwrite` is not given |
| io_error | output_is_input | The output destination is the same as the input |
| io_error | write_failed | An I/O failure while writing to the output (temporary file), or a failure in the rename of the temporary file after verification (per Registry §5 Decision D3, write failures are separated out from the io_error code) |
| unsupported_format | unsupported_format | None of WAV, MP4/MOV and MP3 (`details.format` names the format if it is one of the table in §3 of the probe specification), outside the range of supported PCM formats (float WAV, a format tag other than PCM, **3 or more channels**) |
| unsupported_format | decode_required | An MP4/MOV file or MP3 was passed directly. It must be passed through decode first |
| corrupt_file | invalid_header | A value in the WAV header is invalid (the channel count is 0, the sample rate is 0, block_align does not match the value derived from the channel count and bit depth, the data size is not a multiple of block_align, the PCM bit depth is none of 8/16/24/32), or there are two fmt chunks or two data chunks |
| corrupt_file | missing_required_box | There is no fmt chunk or no data chunk |
| corrupt_file | truncated | The fmt chunk or the data chunk extends beyond the end of the file (`details` states `chunk`, `stated_bytes` and `present_bytes`), or the fmt chunk is less than 16 bytes |
| corrupt_file | no_audio_frames | The file starts with an ID3 tag, but nothing that can be read follows it |
| invalid_argument | invalid_range | The target value is invalid (`--target` / `--true-peak` is not numeric or is not finite, `--true-peak` is a positive value), a violation of option combination rules (`--target` / `--true-peak` specified without `--output`, `--target` absent with `--output` present) |
| verification_failed | mismatch | A mismatch in the exit-side cross-check (a failure of a check other than integrated_loudness. §5.2, §5.3) |
| verification_failed | target_unreachable | The target Integrated and the True Peak ceiling are incompatible and cannot both be reached (the pre-execution determination of §5.1), the input's Integrated cannot be measured and thus cannot be normalized, or the re-measurement at the exit shows Integrated falling short of the target ±0.1 LU (including failure to reach it due to clipping. §5.4) |
| verification_failed | probe_unavailable | The re-measurement for exit-side verification could not be performed (a failure in any of re-reading, re-analyzing, or re-measuring the temporary file). The definition follows the generalized definition of Registry §5 Decision D4 ("re-measurement or re-derivation for verification could not be performed"). Although loudness's verification is composed of built-in processing, this code can occur because it depends on re-reading the written-out temporary file |

### (2) Codes Newly Defined in This Specification

- `target_unreachable` (verification_failed): This specification is the originating source, and it is already registered in Registry §4.6.
- `probe_unavailable` (verification_failed): This specification is the originating source, and it is already registered in Registry §4.6.
- `decode_required` (unsupported_format): This specification and the silence specification jointly originated this code, and it is already registered in Registry §4.3 (its definition was subsequently generalized by Registry Decision D1).

All other codes are references to already-registered codes; this specification defines no other new codes.

### Conformance of the Reference Implementation

- The reference implementation loudness v0.1 now conforms to the classification normalized in this revision: it returns `write_failed` for an I/O failure while writing the output (temporary file) and for a failure in the rename of the temporary file, and it returns `probe_unavailable` when the re-reading or re-measurement of the written output for exit-side verification cannot be performed.

## 8. Advantages Over ffmpeg (loudnorm / ebur128)

Declaration of Principle 6 (overall design §2.1-6). Empirical basis for the comparison: ffmpeg's loudnorm filter and ebur128 filter were compared against the reference implementation loudness v0.1 by feeding them verification fixtures (sine waves, noise, 2-level signals, impulse trains, etc.). Observed results with the filter of §3.2 as corrected in v0.3 (2026-12-23, ffmpeg 6.1.1): the difference in Integrated was 0.00-0.04 LU from ebur128, which prints one decimal, for all fixtures, and 0.01-0.06 LU from loudnorm for normal fixtures (0.19 LU for noise); the difference in True Peak was 0.00-0.01 dB, and the difference in LRA was 0.6 LU for the 2-level signal (due to a difference in percentile method; from v0.2 onward, the method of this specification was fixed as described in §2.3). For the impulse train, the measured values of loudnorm and ebur128 themselves diverged by 1.14 LU, and this component agreed with the ebur128 side to within 0.02 LU.

loudnorm reads slightly low because its default mode measures at 192 kHz, where the passband gain of its filter is 0.03 dB lower than at 48 kHz (§3.2). ffmpeg's ebur128 shows the same step when its input is resampled: the sine of §3.2 reads −3.016 LUFS at 48 kHz and −3.040 LUFS at 192 kHz. The comparison recorded before v0.3 (2026-12, ffmpeg 8.1.2) had found loudnorm within 0.00-0.03 LU. Both were low by a similar amount, so that agreement hid the error corrected in v0.3.

The axes on which this component surpasses them are as follows:

1. **Separation of measurement and normalization, and a structured report**: Even measurement alone returns a machine-readable report, and normalization always returns the measured values, applied gain, and verification results in structured form. loudnorm outputs measured values only as a byproduct of the normalization filter, and ebur128 is measurement-only and performs neither normalization nor reachability verification
2. **Guarantee of attainment**: After normalization, a re-measurement is performed, and success is returned only after the target (±0.1 LU), the True Peak ceiling, and the invariance of the sample count have been cross-checked, and every written sample has been compared with the input sample times the gain. loudnorm declares a target but does not verify that it was reached
3. **Non-attainment is not treated as success**: If the ceiling and the target cannot both be satisfied, failure is returned as `target_unreachable`, either before execution or at the exit. A "close enough" value is never silently treated as success
4. **Processing based on actually measured input preconditions**: The input format and sample count are confirmed by actual measurement at the entry probe before processing. If the declaration and the actual measurement do not match, the operation is rejected before execution
5. **The structured report is first-class**: The measured values, applied gain, and verification results (checks / verified) are always returned to stdout in structured form
6. **Speed (Measured)**: Measured on 2026-12-23 with ffmpeg 6.1.1 on a 4-core virtual machine, 48 kHz stereo 16-bit PCM, best of repeated runs. Measuring 20 seconds took 0.15 seconds, against 0.24 seconds for ebur128 with True Peak (`peak=true`) and 0.82 seconds for loudnorm; measuring 300 seconds took 2.5 seconds, against 3.1 and 10.9 seconds. This is a declaration of measured values and is not a conformance condition of the specification

The axes in which this component is inferior are as follows, and are declared without concealment.

- **Memory (Measured)**: The whole input and its filtered copy are held as f64 values, so the peak grows with the length of the input: 497 MB for 300 seconds of 48 kHz stereo, and 992 MB when the normalized file is written as well. ffmpeg processes the audio as a stream and stayed at 54 MB (ebur128) and 108 MB (loudnorm)
- **Scope of Support**: Only PCM WAV with 1 or 2 channels is supported (§3). ffmpeg measures virtually any format and channel layout

## 9. Open Issues

1. Final behavior when the target is not reached at the True Peak ceiling: A (stop with an error; provisionally adopted in v0.1) / B (apply the maximum gain within the ceiling and explicitly return that the target was not reached)
2. Expansion of the supported scope for 5.1ch: The input-time behavior for v1 has been finalized as "reject 3 channels or more" (§3, §7). What remains open is whether to include it in the supported scope once the channel-weight implementation and verification fixtures are in place
3. (Resolved) Whether float WAV is permitted: Finalized in v0.2 as "not accepted (unsupported_format)"
4. Whether to make LRA and the Momentary / Short-term maximum value mandatory items or leave them optional (§2)
5. Preparation of verification fixtures: Prepare a set of inputs whose expected values can be calculated by hand using known signals (sine waves, synthesized audio with known gain, etc.). In addition, incorporate the EBU Tech 3341 / 3342 test signals as conformance conditions for the measurements in §2 (Integrated / True Peak / LRA), and finalize the tolerances
6. (Resolved) Decimal precision and rounding of the applied gain: Defined in v0.2 in §5.4 (quantization/clipping), §5.2 (matching is performed with f64 values), and §6 (display digits)
7. Whether to provide declared input: v1 will not provide a function to match the caller's expected value (declaration) at the entry point (§5.1). If provided, the definition of the argument and the error code for a mismatch would separately be required
8. Pre-judgment of clipping when --true-peak is not specified: Currently, non-attainment is judged by exit verification (§5.4). Whether to add a pre-judgment based on the sample peak criterion (returning target_unreachable before execution)
## Change History

- v0.5 Draft, correction (2026-12-24): the temporary file has a name of its own (§5.4). Until now it was always called like the output with `.part` behind it, and a file of the user with this name was overwritten
- v0.5 Draft (2026-12-23): The format of the input is decided, and a WAV file is read, by the rules of the probe specification 0.3 (§3.1). What changes: RF64 and BW64 files, files whose sizes are not stated, and files with bytes behind the last chunk are measured instead of refused. A second data chunk is an error; until now the last one was measured without a remark. A missing fmt or data chunk is missing_required_box (was invalid_header). Formats that decode does not read are unsupported_format (some were decode_required), and so is a WAV file with compressed sound inside, such as ADPCM or MP3 (was invalid_header). Errors can have `details` (§7). No measured value changes for files that were accepted before
- v0.4 Draft (2026-12-23): Added the exit check `mismatched_samples` to normalization mode (§5.2). The output file, the measurement and every other field are unchanged. §8 now declares speed and, as axes in which this component is inferior, memory and scope of support
- v0.3 Draft (2026-12-23): Corrected the second stage of the K-weighting filter in §3.2. v0.2 divided its numerator by a₀ and stated that the result matches the BS.1770 table at 48 kHz; it did not (Table 2 gives 1, −2, 1), and every loudness value came out 0.043 dB low. The finding is recorded in §9.3 of the seeded-defect probe document (stage3-detection-probe.md). The numerator is now V/a₀ · (1, −2, 1), which is the table at 48 kHz and keeps the same passband gain at every other sample rate. The reference implementations of loudness and of analyze follow this revision: Integrated, Momentary and Short-term values rise by 0.04 LU and LRA stays the same, except where a block or a Short-term value crosses the −70 LUFS gate. True Peak and Sample Peak do not change. No other definition changed
- v0.2 Draft (2026-12-09): Registry migration completion. §7 already used the two-part form; this revision corrects part (2) to declare all codes this specification introduces — target_unreachable and probe_unavailable (§4.6), and decode_required (§4.3, co-introduced with the silence specification). The stale "Known Discrepancies with the Implementation" note is replaced with a conformance note, since the reference implementation now returns write_failed for write/rename failures and probe_unavailable for verification re-measurement failures. The registry name is unified to "OMVA Error Taxonomy Registry". This completes the Registry §7 migration for this specification.

- v0.1 Draft (2026-12-05): First edition. Drafted as the first component of Stage 3
- v0.2 Draft (2026-12-07): Revision addressing the loudness-related comments from the Fable review (2026-12-07). Main changes:
  - #8: Newly established §2.1, correcting the relative gate to the BS.1770 definition (the loudness computed from blocks passing the absolute gate − 10 LU). The previous wording, "ungated value − 10 LU," was incorrect; the reference implementation had conformed to the standard from the outset (correction of the specification text only)
  - #9: Newly established §5.4, defining the output WAV format (identical to input, canonical form), the quantization rule (half away from zero, no dither), and the handling of clipping (hard clipping, with failure to meet the criterion determined by exit-point verification). Also clarified in §5.2 that "matching is performed using f64 values," thereby resolving §9-6
  - #10: Newly established §3.2, normalizing at the formula level the derivation procedure for the K-weighting filter coefficients (analog prototype constants + bilinear transform) (documenting the reference implementation's current procedure)
  - #11: Newly established §2.2, fixing the True Peak measurement method (4x oversampling + windowed sinc interpolation). Finalization of the tolerance is deferred to when fixtures are prepared (§9-5)
  - #4 (loudness portion): Normalized in §5.4 the write-out via a temporary file (.part) and the handling in case of verification failure (the existing file is not modified)
  - #1 / #24 / #32 (registry migration): Rewrote §7 into the two-column format of registry §6. Replaced the incorrect reference ("the scheme of probe specification §6") with a registry reference, separated write failures into `write_failed` (D3; the reference implementation has not yet followed suit, and the discrepancy is noted in §7), and aligned the definition of `probe_unavailable` with the generalized definition in D4
  - #25 / #27: Newly established §4.1, defining the conditions under which usage errors occur as a closed enumeration, fixing in a table the boundary between numeric grammar and "invalid_range for non-numeric values" (in accordance with registry §3.1 / §3.5), and the handling of option combinations
  - #33: Normalized in §3 and §7 that 3 or more channels are rejected with `unsupported_format` (documenting the reference implementation's current behavior)
  - #34: Removed "matching is performed if a declaration is present" from §5.1, and clarified that declared input is not provided in v1 (moved to open issue §9-7)
  - #35: Recorded in §8 the version compared (ffmpeg 8.1.2), the time of measurement, and the observed results, and included ebur128 among the comparison targets, rewriting the axes of advantage
  - #50 (loudness portion): Corrected the initial status from "not yet implemented" to "reference implementation v0.1 implemented"
  - #56 (loudness portion): Clarified in §3 the enumeration of accepted PCM formats, and clarified in §7 the classification whereby a channel count of 0 is treated as `invalid_header` (the reference implementation's current behavior)
  - Newly established §2.3, fixing the LRA gating (relative gate Γa − 20 LU) and the percentile interpolation method. Resolved §9-3 (float WAV) with "not accepted"
