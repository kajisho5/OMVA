# OMVA Stage 3 Seeded-Defect Probe: Method and Recorded Results

| Item | Content |
|---|---|
| Document name | OMVA Stage 3 Seeded-Defect Probe |
| Version | 0.2 (2026-12-23) |
| Status | **Method fixed, results recorded** (first on 2026-12-18, again on 2026-12-23 after the correction of loudness). It answers the Stage 3 completion condition of the roadmap: "With seeded-defect probing (source material with planted defects), measure and record the detection rate for the planted anomalies" |
| Probe | `tests/detection/run_probe.py` (Python standard library; ffmpeg with libx264 for the black part) |
| Components measured | silence v0.1 (`src/silence.rs`), black v0.1 (`src/black.rs`), loudness v0.1 (`src/loudness.rs`) |
| Primary standard references | ITU-R BS.1770-5 (K-weighting coefficients, gating, the 997 Hz reference reading, the true-peak under-read formula). The definitions of silence and of black are the specifications' own |
| Referenced documents | Roadmap (Stage 3), silence specification v0.1, black specification 0.2-draft, loudness specification v0.3 |

## 1. Positioning

- The acceptance tests of each component (`tests/silence`, `tests/black`, `tests/loudness`) ask "does the report agree with an expected value". This probe asks a different question: **"when a defect is planted in source material, how often does the component report it?"** The answer is a rate per class of defect
- "Seeded defect" here means a defect planted **in the source material**, as in the roadmap. It is not the other use of the word in this repository (a defect planted in an implementation to test a test suite). §7 uses that second technique once, on the probe itself
- The probe changes no component. A defect it finds in a component is recorded in §9 and is not fixed here
- The probe is not run by CI. It needs ffmpeg with libx264 for the black part, and a run takes a few minutes

## 2. Terms

- **Plant**: one anomaly placed in generated material at a known position (a run of frames, a run of pictures, or a whole programme)
- **In-definition plant**: a plant that the component specification says must be reported with the parameters in use
- **Out-of-definition plant**: something a person would call the same kind of defect, but which the definition with the default parameters excludes (for example a silence one frame shorter than the minimum, a picture one luma step above the threshold, a dropout on one channel only). These plants measure the blind area of the defaults. They are not errors of the component
- **Adjusted parameter**: for an out-of-definition plant, the parameter value that brings it into the definition, where one exists. The probe runs the same file a second time with it
- **Reported**: for silence and black, the component reported exactly the runs that the definition places in the planted window, with the exact first and one-past-last index. A report that is off by one frame is not "reported". For loudness, the measured value is judged out of tolerance by the declared rule of §6.1
- **Unexpected report**: a reported run that the definition does not contain, in any file including the files with no plant; for loudness, a compliant programme judged as an anomaly
- **Detection rate**: reported plants divided by planted ones, **per class**. The probe prints no single overall number, because such a number would depend on how many plants of each class the probe chose to generate

## 3. Common Method

1. Material is generated from a seeded generator. Only `random.Random(seed).random()` is used, the method Python keeps reproducible across versions. The default seed is 20261218
2. **The truth comes from the construction of the material and from the definition in the specification**, never from the component. The probe keeps, for every piece it writes, a statement such as "every sample has magnitude at most k" or "every pixel has luma between lo and hi", and derives the expected runs from those statements and the parameters in use
3. Every component run must end with exit status 0 and, where the report has it, `verified: true`
4. Fixtures are written to a temporary directory and deleted. Nothing generated is committed. WAV fixtures are the same on every machine for the same seed. H.264 fixtures depend on the libx264 build, so the versions are part of the record (§8)
5. Exit status of the probe: 0 when every expectation held, 1 when at least one did not, 2 when the probe could not run (missing tool, broken fixture). Expectations: every in-definition plant is reported; no out-of-definition plant is reported with the defaults; every out-of-definition plant is reported with its adjusted parameter; there is no unexpected report

## 4. silence

### 4.1 Material

- PCM WAV, written sample by sample. Formats u8, s16, s24, s32; one or two channels; 8000, 22050, 44100, 48000 or 96000 Hz, chosen by the generator
- The programme around the plants ("carrier") is noise in which every channel of every frame has a magnitude between 5% and 50% of full scale, so no carrier frame is silent for any threshold used
- The largest silent sample magnitude is k = floor(10^(T/20) × 2^(n−1)) for threshold T dBFS and n bits (for the default −60 dBFS: 32 for s16, 8388 for s24, 2147483 for s32, 0 for u8). The minimum length is M = ceil(D × sample rate)

### 4.2 Classes

| Class | Kind | Plant | Adjusted parameter |
|---|---|---|---|
| digital_zero | in-definition | M to 3M frames of zero, inside the programme | |
| below_threshold_noise | in-definition | noise with every sample within ±k (not u8) | |
| at_threshold | in-definition | every sample has magnitude exactly k (not u8) | |
| min_length | in-definition | exactly M frames of zero | |
| at_start / at_end | in-definition | the run touches the first / last frame of the file | |
| split_by_one_frame | in-definition | two runs separated by one loud frame (two plants) | |
| whole_file | in-definition | the file is nothing but zero | |
| one_frame_short | out-of-definition | M − 1 frames of zero | `--min-duration 1.9` |
| short_dropout_0.5s | out-of-definition | half a second of zero | `--min-duration 0.25` |
| just_above_threshold | out-of-definition | every sample has magnitude exactly k + 1 | `--threshold -40` |
| noise_floor_-50dBFS | out-of-definition | noise between k + 1 and the −50 dBFS level in every frame (not u8) | `--threshold -45` |
| dc_offset | out-of-definition | no signal, a constant offset of 1% of full scale | `--threshold -35` |
| click_in_silence | out-of-definition | zero with one loud frame in it; neither half reaches M | `--min-duration 1.0` (both halves must then be reported) |
| one_channel_dropout | out-of-definition | stereo: one channel is zero, the other carries the programme | none: the definition requires every channel to be silent |

Files with no plant are also run; they must report nothing.

## 5. black

### 5.1 Material

- Raw 4:2:0 pictures written by the probe and encoded with libx264 into MP4. Sizes 160x120 to 320x180; 24, 25, 30000/1001, 30 or 50 pictures per second; limited range, or full range (`yuvj420p`, `color_range pc`) for about one clip in three; CRF 18 or 23; eight encoder option sets (with and without B pictures, B pyramid, short and long GOP, open GOP, Baseline and Main profile)
- The carrier is a moving stripe pattern with luma 100 to 220. Black is luma 16 (limited range) or 0 (full range)
- Threshold: T = 16 + floor(p × 219) for limited range and floor(p × 255) for full range (37 and 25 with the default p = 0.10). A picture is black when at least r of its pixels (default 0.98) have luma at most T. The minimum number of pictures is ceil(D × rate), computed with exact fractions

### 5.2 Fixture check

The encoding is lossy, so "what was planted" could differ from "what is in the file". Every clip is therefore decoded once with ffmpeg (one thread, no range conversion) and every picture is classified again from those pixels under each parameter set in use. If that classification differs from the plan for any picture, the probe stops with exit status 2: a broken fixture is not counted as a miss. The decoder used for this check is ffmpeg's, not OMVA's.

### 5.3 Classes

| Class | Kind | Plant | Adjusted parameter |
|---|---|---|---|
| black_middle | in-definition | the minimum number of pictures or more, inside the programme | |
| min_length | in-definition | exactly the minimum number of pictures | |
| at_start / at_end | in-definition | the run touches the first / last picture | |
| split_by_one_picture | in-definition | two runs separated by one programme picture (two plants) | |
| at_threshold | in-definition | flat pictures whose luma is exactly T | |
| noisy_black | in-definition | noise within 12 luma steps above black | |
| small_logo_0.5% | in-definition | black with a bright patch on 0.5% of the picture | |
| dim_fade | in-definition | a fade to black and back; the planted window is the pictures at 5% brightness and black, the pictures at 40% and above are outside it | |
| whole_file | in-definition | the clip is nothing but black | |
| one_picture_short | out-of-definition | one picture fewer than the minimum | `--min-duration 1.9` |
| short_black_1s | out-of-definition | one second of black | `--min-duration 0.5` |
| just_above_threshold | out-of-definition | flat pictures whose luma is exactly T + 1 | `--pixel-threshold 0.11` |
| dark_gray | out-of-definition | flat pictures 11 luma steps above T | `--pixel-threshold 0.2` |
| big_logo_5% | out-of-definition | black with a bright patch on 5% of the picture | `--picture-ratio 0.9` |
| grainy_black | out-of-definition | noise within 64 luma steps above black | `--pixel-threshold 0.35` |
| flash_in_black | out-of-definition | black with one programme picture in it; neither half lasts 2 seconds | `--min-duration 1.0` (both halves must then be reported) |

Clips with no plant are also run; they must report nothing.

## 6. loudness

### 6.1 The decision rule

loudness measures; it does not judge. Target values are passed in from outside (loudness specification §4). To obtain a detection rate the probe applies a declared rule to the measured values:

- target −23.0 LUFS, tolerance ±1.0 LU: a programme is **out of tolerance** when |measured integrated loudness − target| > 1.0
- ceiling −1.0 dBTP: a programme is **over the ceiling** when measured true peak > −1.0

The target and the ceiling are the kind of values a delivery specification gives. The tolerance of ±1.0 LU is the probe's own choice and is not taken from any delivery specification.

### 6.2 The truth

- Material is sine tones, so the integrated loudness has a closed form: L = −0.691 + 10·log10(Σ over channels of a²/2 × G(f)), where a is the peak amplitude and G(f) is the power gain of the K-weighting at the tone frequency
- G(f) is computed from the coefficient tables of BS.1770-5 Annex 1 (Tables 1 and 2, given for 48 kHz). For other sample rates the same response at the same frequency in Hz is used. Before use, the probe checks that these coefficients give a gain of 0.691 dB at 997 Hz and that a full-scale 997 Hz sine comes out at −3.01 LKFS, the two statements the Recommendation makes about them
- Programmes with quiet passages: tones of 250, 500, 1000 or 2000 Hz, so that every 100 ms holds a whole number of cycles; the probe computes the power of each 100 ms slot, forms the 400 ms blocks with 100 ms step, and applies the absolute gate (−70 LKFS) and the relative gate (−10 LU), as in BS.1770-5 Annex 1
- True peak: a sine at one quarter, one sixth or one eighth of the sample rate, sampled symmetrically around every crest. The true peak is the amplitude; the largest sample is cos(π/4), cos(π/6) or cos(π/8) of it, that is 3.01, 1.25 or 0.69 dB lower. The tone has 50 ms fades at both ends
- Formats s16, s24, s32; one or two channels; 32000, 44100, 48000 or 96000 Hz (true-peak classes: 44100, 48000, 96000 Hz)

### 6.3 Classes

| Class | Kind | Plant |
|---|---|---|
| too_loud | in-definition | steady tone, 1.3 to 7 LU above the target |
| too_quiet | in-definition | steady tone, 1.3 to 7 LU below the target |
| too_loud_between_quiet_passages | in-definition | 1.3 to 2.5 LU above the target by the gated measure, with passages 25 LU quieter in between. A meter without gating would read these programmes about on target |
| compliant | compliant | steady tone within ±0.7 LU of the target; must not be judged |
| compliant_with_quiet_passages | compliant | within ±0.7 LU by the gated measure, with quiet passages; must not be judged |
| intersample_over | in-definition | true peak 0.5 dB or more above the ceiling while every sample stays below the ceiling |
| peak_compliant | compliant | true peak 0.5 to 3 dB below the ceiling; must not be judged |
| marginal_intersample_over | marginal | true peak 0.02 to 0.15 dB above the ceiling (rate/4). Recorded, not an expectation |
| marginal_under | marginal, compliant | true peak 0.02 to 0.15 dB below the ceiling (rate/4). Recorded, not an expectation |

One more expectation applies to every programme of the first five classes: the measured integrated loudness must be within 0.01 LU of the closed form, the largest difference loudness specification §3.2 gives for these sample rates, plus half a step of the report's second decimal. In version 0.1 of this document the bound was 0.10 LU, which let the error of §9.3 pass.

## 7. Sensitivity Check of the Probe

A probe that reports 100% is only worth something if it would have noticed a broken component. Before the results were recorded, eight deliberately broken variants of the components were built in a scratch copy of the repository (never committed) and the probe was run against each.

| Broken variant | Probe exit status | Where the probe caught it |
|---|---|---|
| silence: the minimum length is compared with `>` instead of `>=` | 1 | min_length: 12 plants not reported |
| silence: only the first channel is examined | 1 | one_channel_dropout: 12 unexpected reports |
| silence: the threshold is 1% (0.09 dB) too high | 1 | just_above_threshold: unexpected reports |
| black: a pixel is compared with `<` instead of `<=` | 1 | at_threshold and others: the component's own verification stops with `mismatch` |
| black: the minimum duration is compared with `>` instead of `>=` (both scans) | 1 | min_length: plants not reported |
| loudness: the relative gate is removed | 1 | too_loud_between_quiet_passages: measured -22.98 LUFS where the closed form gives -20.83 |
| loudness: the sample peak is reported as the true peak | 1 | intersample_over: 20 plants not reported |
| loudness: the constant is -0.791 instead of -0.691 | 1 | the 0.10 LU bound against the closed form, in all 100 programmes |

All eight were caught. This shows the probe is sensitive to these eight faults; it does not show it is sensitive to every fault.

When the bound against the closed form went from 0.10 to 0.01 LU (2026-12-23), two more variants of loudness were measured with it:

| Broken variant | Probe exit status | Where the probe caught it |
|---|---|---|
| loudness: the numerator of the second filter stage is divided by a₀ (the code before the correction of §9.3) | 1 | the 0.01 LU bound, in all 100 programmes |
| loudness: the numerator is 1, −2, 1 at every sample rate, as in libebur128 | 1 | the 0.01 LU bound, in 39 of the 100 programmes, all at 32000 or 96000 Hz |

## 8. Recorded Results (2026-12-23)

Environment: Linux (Ubuntu 24.04, x86-64), rustc 1.97.0, Python 3.13.18, ffmpeg 6.1.1-3ubuntu5 with libx264. Repository state: main at `97ddb33` with the correction of loudness (loudness specification v0.3). Command: `python3 tests/detection/run_probe.py`, run as its three parts with `--only`. The run takes a few minutes. The probe exited with status 0.

The first results were recorded on 2026-12-18 with main at `05a088b` (after the merge of black v0.1). Every rate was the same. The only line that differs is the integrated loudness against the closed form, which was min -0.052, mean -0.043, max -0.033 LU (§9.3).

Output header: `seed 20261218; python 3.13.18; ffmpeg version 6.1.1-3ubuntu5`

### 8.1 silence

| Class | Kind | Parameters | Planted | Reported | Expected |
|---|---|---|---|---|---|
| digital_zero | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| below_threshold_noise | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| at_threshold | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| min_length | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| at_start | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| at_end | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| split_by_one_frame | in-definition | defaults | 24 | 24/24 (100.0%) | all |
| whole_file | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| one_frame_short | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |
| one_frame_short | out-of-definition | --min-duration 1.9 | 12 | 12/12 (100.0%) | all |
| short_dropout_0.5s | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |
| short_dropout_0.5s | out-of-definition | --min-duration 0.25 | 12 | 12/12 (100.0%) | all |
| just_above_threshold | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |
| just_above_threshold | out-of-definition | --threshold -40 | 12 | 12/12 (100.0%) | all |
| noise_floor_-50dBFS | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |
| noise_floor_-50dBFS | out-of-definition | --threshold -45 | 12 | 12/12 (100.0%) | all |
| dc_offset | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |
| dc_offset | out-of-definition | --threshold -35 | 12 | 12/12 (100.0%) | all |
| click_in_silence | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |
| click_in_silence | out-of-definition | --min-duration 1.0 | 12 | 12/12 (100.0%) | all |
| one_channel_dropout | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |

- in-definition plants reported: 108/108 (100.0%)
- out-of-definition plants reported with the defaults: 0/84 (0.0%)
- out-of-definition plants reported with the adjusted parameter: 72/72 (100.0%)
- component runs: 264; reported items that no plant accounts for: 0

### 8.2 black

| Class | Kind | Parameters | Planted | Reported | Expected |
|---|---|---|---|---|---|
| black_middle | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| min_length | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| at_start | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| at_end | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| split_by_one_picture | in-definition | defaults | 16 | 16/16 (100.0%) | all |
| at_threshold | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| noisy_black | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| small_logo_0.5% | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| dim_fade | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| whole_file | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| one_picture_short | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| one_picture_short | out-of-definition | --min-duration 1.9 | 8 | 8/8 (100.0%) | all |
| short_black_1s | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| short_black_1s | out-of-definition | --min-duration 0.5 | 8 | 8/8 (100.0%) | all |
| just_above_threshold | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| just_above_threshold | out-of-definition | --pixel-threshold 0.11 | 8 | 8/8 (100.0%) | all |
| dark_gray | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| dark_gray | out-of-definition | --pixel-threshold 0.2 | 8 | 8/8 (100.0%) | all |
| big_logo_5% | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| big_logo_5% | out-of-definition | --picture-ratio 0.9 | 8 | 8/8 (100.0%) | all |
| grainy_black | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| grainy_black | out-of-definition | --pixel-threshold 0.35 | 8 | 8/8 (100.0%) | all |
| flash_in_black | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| flash_in_black | out-of-definition | --min-duration 1.0 | 8 | 8/8 (100.0%) | all |

- in-definition plants reported: 88/88 (100.0%)
- out-of-definition plants reported with the defaults: 0/56 (0.0%)
- out-of-definition plants reported with the adjusted parameter: 56/56 (100.0%)
- component runs: 200; reported items that no plant accounts for: 0

### 8.3 loudness

| Class | Kind | Parameters | Planted | Reported | Expected |
|---|---|---|---|---|---|
| too_loud | in-definition | target -23.0 LUFS ± 1.0 LU | 20 | 20/20 (100.0%) | all |
| too_quiet | in-definition | target -23.0 LUFS ± 1.0 LU | 20 | 20/20 (100.0%) | all |
| too_loud_between_quiet_passages | in-definition | target -23.0 LUFS ± 1.0 LU | 20 | 20/20 (100.0%) | all |
| compliant | compliant | target -23.0 LUFS ± 1.0 LU | 20 | 0/20 (0.0%) | none |
| compliant_with_quiet_passages | compliant | target -23.0 LUFS ± 1.0 LU | 20 | 0/20 (0.0%) | none |
| intersample_over | in-definition | ceiling -1.0 dBTP | 20 | 20/20 (100.0%) | all |
| peak_compliant | compliant | ceiling -1.0 dBTP | 20 | 0/20 (0.0%) | none |
| marginal_intersample_over | marginal | ceiling -1.0 dBTP | 20 | 20/20 (100.0%) | (measured) |
| marginal_under | marginal, compliant | ceiling -1.0 dBTP | 20 | 0/20 (0.0%) | (measured) |

- in-definition plants reported: 80/80 (100.0%)
- compliant programmes judged as anomalies: 0/60 (0.0%)
- component runs: 180; reported items that no plant accounts for: 0

- loudness too_loud_between_quiet_passages: without gating the same programmes would read min -0.651, mean +0.023, max +0.956 LU from the target
- loudness compliant_with_quiet_passages: without gating the same programmes would read min -2.739, mean -1.998, max -1.178 LU from the target
- loudness: integrated, measured minus closed form over 100 programmes: min -0.012, mean -0.001, max +0.011 LU
- loudness intersample_over: the largest sample was over the ceiling in 0 of 20 programmes
- loudness: true peak at rate/4, measured minus planted over 55 programmes: min -0.004, mean +0.001, max +0.005 dB (BS.1770-5 gives -0.169 dB as the largest under-read of 4x oversampling at this frequency)
- loudness: true peak at rate/6, measured minus planted over 11 programmes: min -0.005, mean -0.000, max +0.005 dB (BS.1770-5 gives -0.075 dB as the largest under-read of 4x oversampling at this frequency)
- loudness: true peak at rate/8, measured minus planted over 14 programmes: min -0.002, mean +0.001, max +0.005 dB (BS.1770-5 gives -0.042 dB as the largest under-read of 4x oversampling at this frequency)

On 2026-12-18 a second run with `--seed 7` (other material) gave the same rates in every class. It was not repeated on 2026-12-23.

Summary:

| Component | In-definition plants reported | Out-of-definition plants reported with the defaults | The same plants with the adjusted parameter | Unexpected reports |
|---|---|---|---|---|
| silence | 108/108 (100.0%) | 0/84 (0.0%) | 72/72 (100.0%) | 0 in 264 runs |
| black | 88/88 (100.0%) | 0/56 (0.0%) | 56/56 (100.0%) | 0 in 200 runs |
| loudness | 80/80 (100.0%) | (not applicable) | (not applicable) | 0 of 60 compliant programmes judged |

## 9. Findings

### 9.1 Every plant inside the definitions was reported, with exact boundaries

For silence and black, "reported" requires the exact first and one-past-last index, so the rates above are also the rate of exact boundaries. No run reported anything that was not planted.

### 9.2 The blind area of the default parameters

The out-of-definition classes are reported at 0% with the defaults, as the definitions say. This is the practical meaning of the default parameters, and a caller who wants these defects must pass the parameter:

- silence: a dropout shorter than 2 seconds; a silence interrupted by a single loud frame so that neither part reaches 2 seconds; anything above −60 dBFS in every frame (a noise floor at −50 dBFS, a constant offset of 1% of full scale); a dropout on one channel of a stereo file. The last one has no parameter: the definition asks every channel to be silent
- black: black shorter than 2 seconds; black interrupted by a single picture; flat pictures one luma step above the threshold, dark gray; black with a bright area of 5% of the picture; heavy grain
- With the adjusted parameter every one of these plants was reported exactly

### 9.3 loudness read about 0.04 LU lower than the closed form of BS.1770-5 (corrected on 2026-12-23)

- On 2026-12-18 the measured integrated loudness minus the closed form was between −0.052 and −0.033 LU over the 100 tone programmes, mean −0.043 LU. Separately, a full-scale 997 Hz sine at 48 kHz (s24, 20 s) read −3.05 LUFS in one channel and −0.04 LUFS in two, where the Recommendation states −3.01 LKFS for one channel. The difference was the same at 32000, 44100, 48000 and 96000 Hz
- Cause: loudness specification v0.2 §3.2 gave the second filter stage (the high-pass) the numerator b₀ = 1/a₀, b₁ = −2/a₀, b₂ = 1/a₀, and both copies of the measurement (`src/loudness.rs` and `src/analyze.rs`) followed it. BS.1770-5 Table 2 gives b₀ = 1.0, b₁ = −2.0, b₂ = 1.0. With the denominator of Table 2, the numerator 1, −2, 1 has a passband gain of 20·log10(4 / (1 + 1.99004745483398 + 0.99007225036621)) = +0.0433 dB; dividing by a₀ removed exactly that gain. The constant −0.691 is defined against the filter with that gain
- Effect: 0.04 LU is smaller than one step of the first decimal place (0.1 LU) and did not change any judgement in this probe (the planted programmes keep 0.3 LU from the edge of the tolerance)
- Why no test had failed: the acceptance tests allow 0.2 LU, this probe allowed 0.10 LU, and ffmpeg's loudnorm, the closest comparison, reads low by a similar amount for a reason of its own (loudness specification §8)
- Correction: loudness specification v0.3 gives the numerator of Table 2 at 48 kHz and keeps its passband gain at every other sample rate, and both components follow it. Unit tests in both check the filter against Tables 1 and 2 and the −3.01 reading at 32000, 44100, 48000 and 96000 Hz, and this probe now allows 0.01 LU. The measured difference is now between −0.012 and +0.011 LU, of which ±0.005 is the rounding of the report

### 9.4 True peak

- Measured minus planted true peak was within ±0.005 dB in all 80 true-peak programmes (the report has two decimals), at all three tone frequencies. BS.1770-5 gives 0.169, 0.075 and 0.042 dB as the largest under-read of 4x oversampling at these frequencies; the measured error is far inside it
- As a consequence the marginal classes were also judged correctly here (20 of 20 overs as small as 0.02 dB reported, 0 of 20 false). These classes used one tone frequency and the most favourable sample phase for the measurement, so this is not a general statement about overs of that size
- In all 20 intersample_over programmes the largest sample was below the ceiling: a meter that looks at samples only would have reported none of them

## 10. Limits of This Measurement

- The material is synthetic. The rates say how the components behave on these constructions, not how often real programme material contains a defect of each kind
- black was measured on H.264 produced by one libx264 build, at small picture sizes. No other encoder, no 1080p or larger, no interlaced material (the backend does not accept it)
- loudness was measured with stationary sine tones. No speech, music or noise; no LRA, momentary or short-term values; no file longer than about 15 seconds; only mono and stereo (the component accepts nothing else)
- The closed form uses the 48 kHz response of BS.1770-5 at the same frequency in Hz for the other sample rates
- The text of BS.1770-5 was read through a fetching tool, not from a local copy. What supports the transcription: the coefficient tables, the constant −0.691 and the −3.01 LKFS reading are three separately transcribed statements, and the probe verifies at every start that they agree with one another
- 8 to 20 trials per class. A rate of 100% from 8 trials rules out gross failure, not a failure that occurs in a few percent of cases. The exact-boundary criterion and the sensitivity check of §7 are what give the result its weight
- Only one machine and one operating system

## 11. How to Run

```
python3 tests/detection/run_probe.py                 # everything
python3 tests/detection/run_probe.py --only silence  # one component
python3 tests/detection/run_probe.py --seed 7        # other material
python3 tests/detection/run_probe.py --keep          # keep the work directory
```

When a component changes, run the probe again and replace §8 with the new output, keeping the date, the seed and the versions.

## Change History

| Version | Date | Change |
|---|---|---|
| 0.2 | 2026-12-23 | The loudness error of §9.3 is corrected (loudness specification v0.3). The bound of §6.3 goes from 0.10 to 0.01 LU, §7 adds the two wrong filters it now catches, §8 records the new run |
| 0.1 | 2026-12-18 | First version: method, sensitivity check, first recorded results, findings |
