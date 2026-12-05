# OMVA loudness Component Specification (Stage 3, First Component) v0.1 Draft

Created 2026-12-05. The implementation specification for loudness, the first component of Stage 3, "Measure and Adjust," in §4 of the overall design v0.3 (video-editing-engine-overall-design.md). Prerequisites: the loudness entry for Stage 3 in §2 of the inventory (video-engine-tool-inventory.md), and the actual CLI, report, and error classification of the existing components (probe / remux / cut / extract / join).

Status: Draft. Not yet implemented. To be started after the base decode (decode v1, in implementation) is complete.

## 1. Role and Responsibility

- Performs **measurement** and **normalization** of audio. In light of the principle of one component = one responsibility (overall design §2.1-2), the responsibility of loudness is limited to "actual measurement relating to loudness, and gain adjustment based on that actual measurement." Decoding, encoding, and reading/writing containers are not the responsibility of loudness
- The primary standards for measurement are **ITU-R BS.1770** (definition of K-weighting and gating) and **EBU R128 / EBU Tech 3342** (definition of LRA). The final basis for "correctness" is placed not in ffmpeg's loudnorm but in the text of the primary standards (overall design §8, "Independence of Semantics")

## 2. Measurement Items

| Item | Unit | Definition |
|---|---|---|
| Integrated Loudness | LUFS | Gated measurement per BS.1770. K-weighting → 400ms blocks (75% overlap) → absolute gate -70 LUFS → relative gate (ungated value -10 LU). Channel weights follow the provisions of BS.1770 (LFE is excluded) |
| True Peak | dBTP | Inter-sample peak by oversampling of 4x or more |
| Sample Peak | dBFS | The maximum value of the sample values themselves. Listed together with True Peak so that the difference is visible |
| LRA (Loudness Range) | LU | EBU Tech 3342. The 10th to 95th percentiles of the distribution of 3-second short-term loudness (after absolute + relative gating) |
| Momentary / Short-term Loudness | LUFS | Only the maximum value is returned as an optional item (the time series itself is not returned. Outside the scope of v1) |

- Measurement of silent input (all samples are 0, or no blocks remain after gating): Integrated is treated as "cannot be measured," set as `integrated_lufs: null`, and the reason is noted alongside. -∞ is not returned as a numeric value

## 3. Input Interface (Connection with decode v1)

- Input is limited to **PCM WAV files**. loudness does not accept compressed audio directly
  - Assumed main path: the output WAV of the base decode (decode v1: AAC-LC in MP4/M4A → WAV output) is used as-is as input. The handling of decode's report format, structured errors, and presented time of priming (elst) is unified in the manner of the existing components, and loudness may trust that WAV as "actually measured PCM," but re-confirmation by an entry probe is not omitted (§5)
  - Accepted PCM formats: pcm_s16le / pcm_s24le / pcm_s32le / pcm_u8 (the range of codec_name that probe returns for WAV). float WAV will be judged after the output format of decode v1 is finalized (undecided item)
  - Sample rate: arbitrary. K-weighting filter coefficients are derived for each sample rate (fixed coefficients for 48kHz are not reused). Verified sample rates are stated explicitly as test results
  - Channels: mono / stereo are the mandatory scope of v1. 5.1ch can be measured if the BS.1770 channel weights are implemented, but it will not be called "supported" until verification fixtures are in place (undecided item)
- If MP4 or AAC is passed directly, it is not processed silently; it is rejected with `unsupported_format / decode_required`, and the message includes that decode must be run first (following the precedent of extract returning decode_required in response to a request for WAV output)

## 4. CLI and Operating Modes

```
loudness [--format json|xml|csv] <input.wav>
loudness [--format json|xml|csv] <input.wav> --output <out.wav> --target <LUFS> [--true-peak <dBTP>] [--overwrite]
```

- **Measurement mode** (no --output): performs measurement only, and does not rewrite or create any files at all
- **Normalization mode** (--output present): measurement → gain calculation → application → output WAV writing → re-measurement and reconciliation (§5). Gain is **linear gain only** (dynamic processing by a limiter or compressor is outside the scope of v1)
- Target values (--target, --true-peak) are accepted as declarations. Presets (such as -23 LUFS / -1 dBTP for EBU R128, -24 for ATSC A/85, -16 for podcasts) are not baked into the engine. As per the policy of overall design §6-6, delivery specifications are passed from outside via an "interface that supplies specification data," and the loudness body itself only receives target values as arguments
- Exit codes and input/output conventions are unified with the existing components: success 0 / structured error 1 (JSON to stderr) / argument syntax errors display usage and exit with 2

## 5. Verification Design (Common Flow: Entry Probe → Execution → Reconciliation by Exit Probe)

### 5.1 Entry (Before Execution)

- The input is actually measured with its own probe, and that it is WAV/PCM, as well as sample_rate, channels, duration, and sample count, are obtained. If declarations (expected values held by the calling side) exist, they are reconciled here, and if they do not match, it is rejected before execution
- In normalization mode, measurement is completed first, and the required gain and a prediction of the True Peak after application are calculated. **Cost and reachability are returned before execution** (overall design §2.2-10): if applying the gain required for the target Integrated would exceed the True Peak ceiling (the upper limit declared by --true-peak), the fact that the two cannot be satisfied together is returned before execution. In v0.1, at this point it stops as `verification_failed / target_unreachable` and does not create output (provisionally adopted. The final behavior is undecided item §9-1)
- If the measured values of the input themselves cannot be obtained (such as when Integrated cannot be measured due to silence), that fact is returned before execution, without filling in by estimation

### 5.2 Exit (After Execution, Normalization Mode)

- The output WAV is re-measured with its own probe, and the following are reconciled as `checks` (name / expected / actual / ok). The format is the same as that of existing components such as remux
  - `integrated_loudness`: expected = --target, actual = the re-measured value of the output. ok is |actual − expected| ≤ 0.1 LU
  - `true_peak`: expected = at or below the --true-peak ceiling, actual = the re-measured value of the output. ok is actual ≤ ceiling (when --true-peak is not specified, this check is not created)
  - `sample_count`: expected = the sample count of the input, actual = the sample count of the output. ok is an exact match (linear gain does not change the sample count)
  - `sample_rate` / `channels`: must match between input and output
- Success is returned as `verified: true` only when all checks are ok. If even one does not match, the output is deleted and failure is returned with `verification_failed` (overall design §2.2-8, "Output that fails verification is not left behind"). For the code, if the target value was not reached it is `target_unreachable`, and for other reconciliation mismatches it is `mismatch`, the same as the existing components

### 5.3 Verification in Measurement Mode

- Because measurement mode does not create an output file, the reconciliation of §5.2 is not performed. Instead, it confirms that the actual measurements of the entry probe (sample_rate, channels, sample count) match the number of samples actually read for measurement. If they do not match, it is `verification_failed / mismatch` (partial measurement values are not returned silently)

## 6. Report Format

- The format is unified with the existing components: `--format json|xml|csv`; on success the report goes to stdout, and numeric notation (such as duration to the 6th decimal place) also follows the conventions of the probe specification
- JSON skeleton (normalization mode):

```json
{
  "input": { "path": "...", "format_name": "wav", "sample_rate": 48000, "channels": 2, "samples": 480000, "duration": 10.000000 },
  "measurement": { "integrated_lufs": -23.04, "true_peak_dbtp": -1.20, "sample_peak_dbfs": -1.31, "lra_lu": 6.2 },
  "target": { "integrated_lufs": -16.0, "true_peak_dbtp": -1.0 },
  "applied_gain_db": 7.04,
  "output": { "path": "...", "size": 960044 },
  "verified": true,
  "checks": [
    { "name": "integrated_loudness", "expected": "-16.0", "actual": "-16.03", "ok": true }
  ]
}
```

- In measurement mode, `target` / `applied_gain_db` / `output` / `checks` are not output, and up to `measurement` is returned. For input where Integrated cannot be measured, `integrated_lufs: null` is set, and the reason is noted alongside in `measurement.note` (§2)
- XML uses the component name (`loudness`) as the root element and expresses the same content with attributes and elements (the manner of remux). CSV, like probe, has no header and a fixed column order, and is based on the row `measurement, integrated_lufs, true_peak_dbtp, sample_peak_dbfs, lra_lu`

## 7. Error Classification

The classification system is common with the existing components (the system in §6 of the probe specification). loudness returns only the following:

| category | code | Meaning |
|---|---|---|
| io_error | file_not_found | The input file does not exist |
| io_error | io_error | Other input/output errors |
| io_error | output_exists | The output destination already exists and --overwrite is absent |
| io_error | output_is_input | The output destination is the same as the input |
| unsupported_format | unsupported_format | Not WAV/PCM, or outside the range of supported PCM formats |
| unsupported_format | decode_required | Compressed audio (MP4/AAC, etc.) was passed directly. Run decode first |
| corrupt_file | invalid_header | A value in the WAV header is invalid |
| corrupt_file | truncated | The file is cut off in the middle |
| invalid_argument | invalid_range | A target value is invalid (--target is not numeric, --true-peak is a positive value, etc.) |
| verification_failed | mismatch | Mismatch in exit reconciliation (§5.2, §5.3) |
| verification_failed | target_unreachable | The target Integrated and the True Peak ceiling cannot be satisfied together and could not be reached |
| verification_failed | probe_unavailable | Re-measurement (probe) at the exit could not be executed |

- The only code newly defined in this specification is `target_unreachable`, and its place is under `verification_failed`. All others reuse the codes of the existing components

## 8. Points Better Than ffmpeg (loudnorm)

Declaration of Principle 6 (overall design §2.1-6). The axes on which this component surpasses it are as follows:

1. **Separation of measurement and normalization**: Even for measurement alone, a machine-readable report is returned. loudnorm outputs measured values as a by-product of a normalization filter, and is not a first-class interface for measurement alone
2. **Guarantee of reaching the target**: After normalization, it re-measures, reconciles that the target ±0.1 LU, the True Peak ceiling, and the sample count are unchanged, and only then returns success. loudnorm, even if a target is declared, does not verify that it was reached
3. **Not treating failure to reach as success**: If the ceiling and the target cannot be satisfied together, failure is returned as `target_unreachable`, either before execution or at the exit. It does not silently treat a "close value" as success
4. **Actual measurement of input prerequisites**: Processing is performed after confirming the input format and sample count by actual measurement with the entry probe. If the declaration and the actual measurement do not match, it is rejected before execution
5. **Structured reports are first-class**: Measured values, applied gain, and verification results (checks / verified) are always returned structured to stdout

## 9. Undecided Items

1. Final behavior when the target is not reached due to the True Peak ceiling: A (stop with an error. Provisionally adopted in v0.1) / B (apply the maximum gain within the ceiling and return it with an explicit indication that the target was not reached)
2. Scope of 5.1ch support: implementation of the channel weights is possible, but it will not be called "supported" until verification fixtures are in place (§3)
3. Whether float WAV is acceptable: awaiting finalization of the output format of decode v1 (§3)
4. Whether to make LRA and the Momentary / Short-term maximum values mandatory items or leave them optional (§2)
5. Preparation of verification fixtures: prepare a set of inputs whose expected values can be calculated by hand from known signals (sine waves, synthesized speech of known gain, etc.)
6. Decimal precision and rounding of applied gain: the number of digits of `applied_gain_db` in the report, and the rounding rule when applying to samples

## Changelog

- v0.1 draft (2026-12-05): First version. Drafted as the first component of Stage 3
