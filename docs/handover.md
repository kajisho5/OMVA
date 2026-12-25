# OMVA Handover Document (Fable)

Created on 2026-12-05 by claude-fable-5. Basis: OMVA Overall Design v0.3 (video-editing-engine-overall-design.md) and the state of progress as of 2026-12-05. Updated on 2026-12-09: refreshed §4 (current position, now 10 completed components), §4.2 (repository structure), §4.3 (API cost record), §8 item 5, and §9 (the next move) to match the current implementation tree. The original 2026-12-05 creation basis above is left as-is for history; where this document and the 2026-12-05 state differ, the 2026-12-09 update is authoritative.

# OMVA Handover Document (docs/handover.md)

Created on 2026-12-05. Updated on 2026-12-09 to reflect the current 10-binary tree and the progress made since creation. Updated on 2026-12-18 for inter-frame (P/B slice) decoding in the H.264 backend, and again for the black component (11 binaries). Intended readers: implementers (human or AI agent) joining OMVA for the first time. This document summarizes Overall Design v0.3 (docs/design.md) and the current state of progress, and aims to put the reader in a state where they can immediately start implementing the next component. When unsure about a judgment, return to design.md §2 (philosophy).

---

## 1. What this project is

**OMVA** (Open Media Verification Architecture, provisional name) is a project to **make ffmpeg completely a thing of the past**. It replaces all of the roles that ffmpeg carries with an in-house implementation that is replaceable component by component, and creates a "new ffmpeg" that AI can use without problems, without relying on guesswork.

- **North Star (final form)**: Zero dependence on ffmpeg. Do not use it as a fallback for execution, as the ground truth for verification, or as an internal component. Reach the form of a set of components + a single tool that bundles them.
- **Integration image**: OMVA is "a database for video".
  - **Data layer** — Measures the source material and holds it as typed data (the evolved form of probe). If you query it, measured values are returned.
  - **Planning layer** — Receives a declaration ("what is wanted") and converts it into a combination of components and a cost estimate. It is the heart, and it has substance as a component.
  - **Execution layer** — The components themselves. They are replaceable, and each has a contract and verification.
- If ffmpeg is "a tool that executes commands", OMVA is "a foundation where, against source material as data, you query by declaration and results are returned with verification". This conversion is the substance of "easy for AI to use".
- Market confirmation (2026-12-05): There are multiple AI-oriented video editing products, but the engine is without exception still FFmpeg. No attempt to rebuild the engine itself on an AI premise has been confirmed, and this plan fills that blank.

The repository is GitHub **kajisho5/OMVA** (public, MIT license). The language is Rust, and zero external crates, std only, is the default. It is locally complete (offline operation, no API key required), and it will not be made into a hosted service.

---

## 2. Premises and philosophy (summary of design.md §2)

The criteria for all judgments. Each time you make a single component, confirm that it satisfies the following.

1. **Measurement is truth, guesswork is a hypothesis** — Every operation starts from probe's measured values. Do not make AI's guesswork an input.
2. **Operations are small, contracts are explicit** — 1 component = 1 responsibility. Make the types of the input and output (resolution, fps, codec, audio ch, etc.) explicit, and reject combinations that do not match **before execution**.
3. **Build verification into each component** — After execution, compare the expected values against the measured values, and stop if they diverge. Structurally prevent "assuming it was done".
4. **Return failures in structured form** — Return unsupported / corrupt / type mismatch, etc., with a cause classification, and make AI's retry judgment faster.
5. **Codecs are replaceable backends** — Implementing the algorithm in-house is not itself the purpose, but do not include the ffmpeg/libav family among the backend candidates.
6. **Nothing is complete unless it is better than ffmpeg in every respect** (the principal's instruction. For how to measure, see §4).
7. **Source material is data, not a file** — Handle the contents (streams, samples, times, metadata) as typed data, and do not leak the circumstances of the file format to AI.
8. **Editing is a declaration, not a command** — Conversion into an execution plan is the engine side's responsibility.
9. **Do not break it, and make it reversible** — Do not rewrite the input. Do not leave output that failed verification. Hold intermediate states in units that can be re-executed, so that only the failed component can be redone.
10. **Handle things in units of meaning** (scenes, utterances, intervals) — However, this is the role of the analysis components from Stage 3 onward, and is not included in the completion conditions for the engine body.
11. **Return the cost before execution** — The responsibility of the planning layer.

Defaults for efficiency (design.md §3): Library calls are the correct form (process startup is only when using the CLI) / The copy path of "do not touch the parts that do not change" is the default / Time-chunk parallelism is permitted only with boundary comparison verification / Reuse probe results between components as a "passport" / Re-execute failures per component / For HW acceleration, include in the contract the two-tier structure of "use it if available, and if not, fall back to the CPU path".

---

## 3. Major policies (never deviate from these)

### 3.1 "Nothing is complete unless it is better than ffmpeg in every respect"

Each component is not passed merely for having "matched" in a comparison against ffmpeg's equivalent function. The completion condition for a component is that it **outperforms in measured terms on at least 1 axis among accuracy, presence or absence of verification, way of failing, speed, and size, and does not silently underperform on the other axes**. Record the axis on which it outperformed, for each component.

### 3.2 The final form has zero ffmpeg dependence

Only during the transition period, an ffmpeg fallback for operations for which there is no in-house component, and the use of ffmpeg in difference verification, are permitted. However, these are **time-limited "temporary installations"**, and are not permanent design elements. Starting from the operations for which components are in place, remove the fallback, and when 100% of operations with a track record can be processed in-house, the temporary installations will be removed. Even during the transition period, ffmpeg is not the "ground truth" but only a "difference detector". The final basis for "correctness" is placed in the wording of the primary specifications (ISO BMFF, EBU R128, etc.).

### 3.3 How to measure completion (design.md §9)

- Do not use unmeasurable expressions such as "can be used without problems" or "most" as completion conditions. Define a representative task suite, and measure by the success rate, the detection rate of verification, and **the number of "silent" failures (zero is the condition)**.
- Concretization of the task suite will be done after the data from Stage 0 (collection of usage records) is in place.

---

## 4. Current position (as of 2026-12-09)

### 4.1 Completed components (10)

| Component | Source | Role | Verification record |
|---|---|---|---|
| **probe v1.1** | src/main.rs | Parses the headers of MP4/MOV, MP3, and WAV in-house, and returns measured values in JSON/XML/CSV | **51/51 items matched** ffprobe. Zero external crates, single binary 557KB. Structured errors (JSON with classification to stderr, exit code 1) |
| **remux v1** | src/remux.rs | MP4/MOV to MP4 stream copy | Built-in verification 16/16. **Matched in all fields (identical down to file size)** with ffmpeg -c copy output. With framemd5, **all 731 frames matched**. Preserves 2 audio tracks. Input with subtitles is rejected with a structured error (does not silently drop it). faststart default ON |
| **cut v1** | src/cut.rs | Stream-copy extraction by time specification | **All 35 tests passed**. It starts with the picture on the screen at the requested time. The measured actual_start and how much stays hidden in the file are **explicitly stated in the report**, eliminating "silently shifting". With framemd5, **120 frames completely matched** for the relevant interval. Preserves 2 audio tracks. An out-of-range specification is invalid_argument (a classification newly established in this component) |
| **extract v1** | src/extract.rs | MP4 to M4A audio extraction (stream copy) | **All 37 tests passed**. The output **432 packets** completely matched the input and the ffmpeg extraction output. With multiple audio tracks, it explicitly states which number was extracted (can be selected with --track). No audio, or a WAV specification (decoding required), is a structured error |
| **join v1** | src/join.rs | Stream-copy concatenation | In the re-concatenation of 2 cut source materials, **300 frames** completely matched the original and were in order, and the continuity of the boundary times was also confirmed. A parameter mismatch (resolution, codec, presence or absence of audio) is rejected with a structured error with a reason |
| **decode v1** | src/decode.rs | Self-contained in-house AAC-LC and MP3 decoding to WAV (the audio decoding foundation) | Both codecs decode without any external crate or OS codec dependency. Peak and RMS are included in the report. Files of about ten seconds take less time than with ffmpeg 9.1, longer ones more: 2.6 times as much for five minutes of AAC and 1.6 times for MP3 (comparison-with-ffmpeg.md) |
| **loudness v0.1** (spec v0.3) | src/loudness.rs | Loudness measurement, the first Stage 3 component | Implemented and marks the start of Stage 3. The specification (v0.3) is ahead of the implementation (v0.1); no detailed per-fixture verification figures are recorded in this document beyond that the component exists and builds |
| **silence v0.1** | src/silence.rs | Silence interval detection, the second Stage 3 component | Implemented alongside loudness. No detailed per-fixture verification figures are recorded in this document beyond that the component exists and builds |
| **black** (specification 0.3-draft) | src/black.rs | Black-segment detection on the H.264 video track of MP4/MOV, the third Stage 3 component and the first consumer of multi-frame decoding | Since 2026-12-24 it examines every picture that the movie shows (edit list, pauses, fragmented files), one after the other. **The whole report agreed with an independent computation on the pictures ffmpeg 9.1 decodes in 28 acceptance cases** (`tests/black/run_tests.py`; needs ffmpeg with libx264, not run in CI), plus 30 unit tests on hand-built pictures and movies. Requests are processed on worker threads, and the report and the error returned do not depend on their number. Recorded inferior axis: on the two measured 1080p inputs, 2.0 to 2.4 times slower than `blackdetect` of ffmpeg 9.1 with an IDR picture every 30 pictures and 4.7 to 5.8 times with a single IDR picture (with ffmpeg's default threads). Peak memory no longer grows with the distance of the IDR pictures: 44 MB instead of 938 MB for 300 1080p pictures with a single one. Open issues are in §11 of the black specification |
| **frame** (specification 0.3-draft) | src/frame.rs | Extraction of the picture that is on the screen at a requested time to PNG, via the in-house H.264 decode backend | Until 2026-12-24 it returned the nearest key frame. Now it decodes from the IDR picture in front to the requested one, and follows the composition times and the edit list, also in fragmented files. **The acceptance tests compare 1,341 requested times over 9 movies with the times that follow from how these were made, and find the pixels of 254 pictures equal to ffmpeg's** (`tests/frame/run_tests.py`). `ffmpeg -ss t -frames:v 1` returns the next picture instead, and nothing at all behind the last one. Pictures of rotated recordings are returned as they are coded, without a word (open). The areas of the decoder that are not verified are recorded in §12 of the backend specification |
| **analyze v1** (specification 0.5-draft) | src/analyze.rs | Cross-cutting material-map report, aggregating other components' measured values | **Produces no media output.** Since 2026-12-24 its keyframe times are those at which the movie shows the key frames, and the acceptance tests find that frame and cut meet a key frame at each of them (`tests/analyze/run_tests.py`). A movie is no longer read into memory as a whole |

With this, Stage 1 (reading) and Stage 2 (cutting and extracting) remain complete. The decoding-foundation question that an earlier revision of this document treated as blocking Stage 3 has been resolved in-house: decode provides the audio decoding foundation, and frame's H.264 backend (v1; I, P and B slices since 2026-12-18) provides the video decoding foundation used so far. Stage 3 (measuring and adjusting) is under way: loudness, silence and black (black-frame detection, 2026-12-18) are built. analyze is a cross-cutting report component that sits outside the stage numbering and produces no media. Stage 4 (encoding) and single-binary integration have not been started. Because this is ahead of the description in the table in §4 of the design document, treat this document as authoritative for progress.

### 4.2 Repository structure

- **src/** — main.rs (probe), remux.rs, cut.rs, extract.rs, join.rs, decode.rs, loudness.rs, silence.rs, black.rs, frame.rs, analyze.rs. Each component is an independent binary (11 binaries total, matching the `[[bin]]` entries in Cargo.toml).
- **docs/** — design.md (Overall Design v0.3), tool-inventory.md (inventory of the ffmpeg-skill 42 tools), fable-review.md (critical review by Fable), roadmap.md (stage-by-stage roadmap, kept in step with this document), error-taxonomy.md (error classification reference, kept in step with the implementation), handover.md (this document).
- **tests/** — Test scripts (for each component). If there are fixtures, the results can be reproduced.
- With README (English) and MIT license. The local entity is ~/workspace/probe-tool/.
- **The test media fixtures (approx. 7.3MB, 16 files) are not in the repository**. Due to the constraints of the GitHub connector (text only), they are stored in "OMVA テストフィクスチャ.zip" on Google Drive. Be sure to obtain them before starting work.

### 4.3 API cost record (reference)

probe approx. $0.79 / probe v1.1 fix approx. $0.29 / remux approx. $1.74 / cut approx. $1.67 / extract approx. $0.75 / join approx. $1.15 / decode approx. **$13 cumulative** across its build and fix rounds (the larger figure reflects building two full self-contained audio decoders rather than a stream-copy component). $1 to $2 per component was the guideline through join. loudness, silence, frame, and analyze were built in later rounds; **no per-component cost figure was kept for them**, and none is invented here.

---

## 5. The pattern for making components (established. The next components also follow this pattern)

### (a) Common flow

All components operate in the order **probe at entry (measurement) → execution using the measured values → probe at exit (comparison and verification)**. If verification does not match, **delete the output file**, and end with exit code 1 with a structured error of the verification_failed classification. On success, return a report that includes the difference between the request and the measurement (example: actual_start).

### (b) The style of contracts

Explicitly state, for each component, the prerequisites for the input and the guarantees for the output (types such as resolution, fps, codec, audio ch, and track configuration), and reject combinations that do not match **before execution**. Confirm the prerequisites with the measured values from the entry probe before entering execution. This is the application to the engine of the idea of ffmpeg-skill's _contract.py, and the code is not ported.

### (c) The style of structured errors

- Output JSON with a classification to **stderr**, and end with **exit code 1**.
- Examples of existing classifications: `unsupported_format` / `corrupt_file` / `io_error` / `invalid_argument` / `verification_failed`. If a new classification is needed, add it as with cut's invalid_argument, and record it.
- The starting point of error design is to structurally eliminate the three types of failure, **"silently drop" (example: the second audio track disappears), "silently shift" (example: start position 21ms), and "silently stop" (hang)**. Include hang countermeasures (timeout, monitoring, cancellation) in the contract as well.
- Do not silently pass through, and do not silently discard, unsupported input (example: subtitles included in remux, WAV output in extract); reject it with a structured error.

### (d) How to proceed with implementation

1. **Fix in advance** the component's specification (contract, error classifications, verification items, test items).
2. Generate the implementation code with the Anthropic API (**claude-sonnet-5**, SSE streaming).
3. The directing side performs application, building, testing, and comparison against ffmpeg.
4. **Rust, zero external crates (std only) is the default**. Add each component as an independent binary.
5. **If Claude returns a change outside the instructions, do not adopt it and revert it**. Make changes to the specification on the specification side, and do not leave them to generation.

### (e) Methods of testing and comparison

- Compare the output with **both the in-house probe and ffprobe** (difference detection during the transition period. ffprobe is not the ground truth).
- **framemd5** for frame-by-frame comparison (records of remux 731 frames, cut 120 frames, join 300 frames, frame 27 fixtures pixel-exact).
- **Byte-by-byte comparison per packet** (record of extract 432 packets).
- **Error-case tests**: Always include whether unsupported, corrupt, out-of-range, parameter mismatch, etc., are rejected with the correct classification.
- Place the test scripts **under tests/, for each component**. Obtain the fixtures from the zip on Google Drive.
- Be aware of the three layers of verification (design.md §6-5): (1) Self-verification = comparison with the in-house probe (2) Specification verification = comparison against expected values derived from the primary specifications (3) Difference verification = comparison against an independent implementation (ffmpeg during the transition period). Do not let a common-cause failure, in which the in-house probe and the in-house mux share the same misreading of a specification, pass through (2) and (3).
- In the future, introduce seeded-defect probing (planting a defect and testing whether it can be detected) and a fuzzing discipline into the in-house parsers.

---

## 6. Comparison criteria against ffmpeg

**Every change is compared with the latest ffmpeg** in right answers, time and memory (decisions of the owner of 2026-12-23 and 2026-12-24). `tests/versus/run_tests.py` does it, also in CI, and fails if OMVA is behind in something for which no reason is listed. The rules and the state are in comparison-with-ffmpeg.md. ffmpeg itself can be wrong (the owner's remark of 2026-12-23): the right answer has to follow from the material, the standard or a known signal.

**Matching is the minimum condition, and is not a pass.** For a component to be complete, it is necessary that it **outperform in measured terms on at least 1 of the following axes, and not silently underperform on the other axes**: accuracy / presence or absence of verification / way of failing / speed / size.

Actual examples:

- **Accuracy of cut's packet selection**: The in-house cut accurately selects the 120 packets needed for the relevant interval (ffmpeg outputs 122 packets under the same conditions). And, with framemd5, 120 frames completely matched.
- **Explicit statement of the measured start position**: actual_start and the length of what is in the file but not played are explicitly stated in the report. A structural improvement over ffmpeg's "silently shifting".
- **Built-in verification**: remux has built-in exit verification 16/16, and if it does not match, it does not leave the output. ffmpeg does not have this mechanism.
- **Structuring of failure**: Inputs with subtitles, with no audio, and with a parameter mismatch are rejected with a classified error. An improvement over ffmpeg's "silently dropping". The H.264 backend's explicit refusals are the same idea: a request that does not start at an IDR picture is rejected with `non_idr_start_not_supported`, and the parts of the standard it does not implement (frame_num gaps permitted by the SPS, slice groups) are rejected with `backend_failure` rather than silently mis-decoded.
- **Speed and memory**: for a minute of 1080p, remux, cut, extract and join take less than half the time of ffmpeg 9.1 and less than a quarter of its memory. comparison-with-ffmpeg.md §4.1 names what OMVA is behind in, and why.

When a component is complete, be sure to record "on which axis it outperformed" (design.md §9).

---

## 7. Where the materials and assets are

| Asset | Location | Contents |
|---|---|---|
| Source code and test scripts | GitHub kajisho5/OMVA (public) | src/ 10 components, tests/, README, MIT license |
| Overall Design v0.3 | docs/design.md in the same repository | The parent document of this document. Philosophy, structure, completion conditions |
| Inventory of the 42 tools | docs/tool-inventory.md in the same repository | Operation classification of ffmpeg-skill (reading 8 / measuring and adjusting 6 / cutting and extracting 2 / writing out 3 / converting 22 / execution foundation 1). The backing on the actual-record side for the component list |
| Fable review | docs/fable-review.md in the same repository | The critical review that became the basis for the v0.3 revision |
| Roadmap | docs/roadmap.md in the same repository | Stage-by-stage roadmap, kept in step with this document |
| Error taxonomy | docs/error-taxonomy.md in the same repository | Error classification reference, kept in step with the implementation |
| Test fixtures | Google Drive "OMVA テストフィクスチャ.zip" | The actual media, approx. 7.3MB, 16 files. Not in the repository |
| Assets on the ffmpeg-skill side | ffmpeg-skill project | Taxonomy of failures (the three "silently" types), the actual test corpus (strange files, broken files), the discipline of VDC. **Do not port the code. Bring in only the ideas and the actual objects** |
| Local entity | ~/workspace/probe-tool/ | Working directory |

---

## 8. Undecided matters (design.md §10. Do not decide them arbitrarily)

1. **Official name** — OMVA is a provisional name. The official decision is separate.
2. **Determination of the format priority order** — Awaiting data from Stage 0 (collection of usage records). For the time being, MP4/MOV, MP3, and WAV.
3. **Timing for integrating the components into a single binary + subcommands** — After the name is determined.
4. **Timing for starting publication of the specifications** — The first target is likely to be probe's contract.
5. **Further backend scope for the decoding foundation** — The first-backend question that an earlier revision of this document listed here as the most important undecided matter has been resolved: both the audio decoding foundation (decode) and a video decoding foundation (the H.264 backend used by frame; I, P and B slices) were built **in-house**, not via an OS/HW backend. What remains undecided is the scope of further backend work: whether to support additional video codecs, and whether any OS/HW backend is ever introduced as a secondary path.

---

## 9. The next move

The decoding-foundation question that this section previously treated as blocking Stage 3 has been resolved: **decode** provides a self-contained, in-house AAC-LC and MP3 audio decoding foundation, and **frame**'s H.264 backend v1 provides an in-house video decoding foundation (I, P and B slices; progressive, 4:2:0, 8 bit). The "OS/HW backend first" path considered for video in an earlier revision of this document was not taken.

With that foundation in place, Stage 3 is under way: loudness (v0.1; spec v0.3), silence (v0.1) and black (v0.1) are done. The honest next items are:

1. **Closing the unverified areas of inter-frame decoding** — the H.264 backend decodes P and B slices as of 2026-12-18 (backend contract 0.3), but four points are recorded as not verified in §12 / §14 of the backend specification (two situations where ffmpeg 6.1.1 disagrees and the standard's text has not yet been used to decide, the hand-built test tools in combination with CABAC and residual data, and table comparison against the printed standard). black (since 2026-12-18) and frame (since 2026-12-24) consume multi-frame decoding.
2. **Decoding speed and a sequential decode API** — with a single IDR picture black is about 2.5 to 2.9 times slower than single-threaded ffmpeg `blackdetect` on the measured 1080p input, because one request is decoded on one thread, and it holds every decoded picture between two IDR pictures in memory because the backend contract is batch-style. Both are recorded in §11 of the black specification.
3. **Encoding / Stage 4** — not started. It should follow the same component pattern as §5: fix the contract → entry probe → execution → exit verification → structured errors → difference verification against ffmpeg output (as a temporary installation) → measured outperformance on at least 1 axis.

Something that can still be placed in parallel: **Stage 0 (measurement of usage records)** remains the foundation for the priority order and the concretization of the task suite, and has not yet been started. It is the work of putting opt-in usage recording into the ffmpeg-skill side, and can be advanced independently.

---

## 10. Things you must not do

1. **Do not rewrite the input.** The original source material is always invariant.
2. **Do not leave output that failed verification.** Delete it and use exit code 1 with verification_failed.
3. **Do not silently pass through what is unsupported.** Reject inputs and combinations that cannot be handled with a structured error. Silently dropping a part (track disappearance), silently shifting, and silently stopping are all prohibited.
4. **Do not substitute guesswork for measurement.** Always start from probe's measured values. Do not use AI's guesswork, a file name, or an extension as a basis.
5. **Do not make ffmpeg the ground truth or a permanent fallback.** Use it only as a difference detector during the transition period and as a time-limited temporary installation. In the final form, do not use it as execution, verification, or an internal component in any respect. Do not put the ffmpeg/libav family among the backend candidates.
6. **Do not call it complete on "it matched" alone.** Show, and record, that it outperforms ffmpeg in measured terms on at least 1 axis and does not silently underperform on the other axes.
7. **Do not add external crates without permission.** std only is the default. Make exceptions explicitly as a design judgment.
8. **If Claude returns a change outside the instructions, do not adopt it.** Fixing the specification comes first, generation comes after.
9. **Do not talk about completion in unmeasurable words.** Do not use "it roughly works" or "it almost matches" as completion conditions. Show it with numbers.
10. **Do not let the scope run wild.** Analysis in units of meaning (scenes, utterances) is an extension from Stage 3 onward, and is not included in the completion conditions for the engine body. Do not arbitrarily determine the undecided matters (§8); state them explicitly as undecided.
