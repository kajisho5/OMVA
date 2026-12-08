# Phase 2, First Component "remux" Specification Draft (v0.2)

Created 2026-12-05, revised 2026-12-07 (v0.2). The subject is **remux (stream-copy remultiplexing)**, selected as the top candidate for Phase 2 in the inventory ("Video Editing Engine: Inventory and Prioritization of Operations"). This document is a design-level specification and does not include implementation.
## 1. Purpose and Positioning of the Component

- Role: Copies all streams of the input media sample by sample, without decoding or encoding, and re-wraps them correctly into an MP4 container for output
- Positioning: This is the minimal implementation of the cross-cutting component "write out (mux)" in the overall design, and serves as the foundation for Stage 2 (cut, extract, concatenate). The mux writer built here is shared by subsequent components
- Existing Counterpart: `export.py --preset copy` (including `--repair`) in ffmpeg-skill
- Correspondence with Design Philosophy: Inputs are validated in advance using measured values from probe (Philosophy 1, 2), and outputs are validated afterward using an in-house probe (Philosophy 3). Failures are classified and returned (Philosophy 4)
## 2. Scope

### In Scope (v1)

- Input containers: MP4 / MOV (aligned with the coverage of probe v1)
- Output container: MP4 only
- Streams: all video and audio tracks are copied ("no silent dropping" is the contract. If a track is to be dropped, an error must always be raised)
- Support for faststart (placing moov before mdat)
- Whether to include resilient skipping for corrupted input is subject to a decision (branch 5 in §9)

### Out of Scope (v1)

- Any conversion involving re-encoding (the domain of stage 4)
- Input formats other than MP4/MOV (MKV, MPEG-TS, etc.) and output formats other than MP4
- Extraction of a time range (the domain of cut; this component only copies the entire range)
- Processing that requires decoding (WAV extraction, frame extraction, etc.)
---

## 3. Invocation Interface (CLI)

The CLI conforms to the probe v1 convention (`probe [--format json|xml|csv] <file>`, with errors output as structured JSON to stderr and exit code 1).

```
remux [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] <input> --output <output>
```

| Argument | Required | Description |
|---|---|---|
| `<input>` | ○ | Input file path (MP4/MOV) |
| `--output <path>` | ○ | Output file path (.mp4). A path identical to the input is always rejected |
| `--format json\|xml\|csv` | | Format of the execution report. Defaults to json (same as probe) |
| `--faststart` | | Places moov at the beginning. The default is faststart, so moov is placed at the beginning even if this is not specified (confirmed in Branch 3 of §9) |
| `--no-faststart` | | Places moov at the end |
| `--overwrite` | | Allows overwriting if the output destination already exists. Without this flag, the operation fails if the destination already exists (§6) |

In v1, each component is implemented as a separate binary (confirmed in Branch 1 of §9). Integration into a single binary is addressed in a future integration phase. In this document, `remux` is used as the component name.
## 4. Input Types (Pre-Execution Contract Check)

Before execution, this component measures the input using its own probe, and if the following are not satisfied, it fails without performing any write operations.

| Check | Condition | Classification on Failure |
|---|---|---|
| File Existence | The input exists and can be read | `io_error / file_not_found` |
| Container Determination | Can be parsed as MP4/MOV | `unsupported_format / unsupported_format` |
| Corruption Determination | The moov and each track's sample table can be traced through to the end | One of `corrupt_file / truncated`, `invalid_header`, or `missing_required_box` (the `corrupt_file` returned by this component is limited to these 3 codes. §8) |
| Presence of Streams | There is at least one video or audio track | `unsupported_format / no_streams` (newly added) |
| Track Type | All tracks are within the scope supported by this component (video, audio) | `unsupported_format / unsupported_track_type` |
| Storability | Each codec is in a combination that can be stored in MP4 | `unsupported_format / unsupported_combination` (newly added) |
| Output Destination | The output path differs from the input, or does not already exist, or `--overwrite` is specified | `io_error / output_exists` (newly added) |

If the input contains a track type that is not supported (such as subtitles), it must not be silently dropped; processing must fail with `unsupported_track_type` (§4; finalized in branch 2 of §9).

### 4.1 Storable combinations (normative list)

The §4 storability check is judged solely against the following closed list of stsd sample-entry types. Comparisons are performed case-sensitively on the raw fourcc bytes read from the sample entry; no normalization (e.g. lowercasing) is applied for this check. Every stsd entry of every track in the input — not only the first — must appear in this list.

- Video tracks (`hdlr` type `vide`): `avc1` (H.264), `hev1` and `hvc1` (HEVC), `av01` (AV1), `mp4v` (MPEG-4 Part 2), `vp09` (VP9).
- Audio tracks (`hdlr` type `soun`): `mp4a` is storable only when its `esds` `objectTypeIndication` is `0x40` (AAC), `0x6B`, or `0x69` (MP3); any other `objectTypeIndication` under `mp4a` is not storable. `ac-3` (AC-3) and `ec-3` (E-AC-3) are storable unconditionally.

Any sample-entry type, or `mp4a`/`objectTypeIndication` pairing, not listed above fails uniformly with `unsupported_format` / `unsupported_combination`, regardless of the specific reason it is excluded. Examples that are therefore not storable in v1 include ProRes sample entries (`apch`, `apcn`, and other ProRes fourccs), PCM audio entries (`in24`, `in32`, `sowt`, `twos`, and similar), `alac`, Opus audio entries, and `avc3`.

This list may only be extended or altered by revising this specification; implementations must not infer storability from codec families, container profiles, or other out-of-band knowledge.

A track whose `hdlr` handler type is neither `vide` nor `soun` (for example, a timecode track) is rejected earlier, under `unsupported_track_type`, and is not subject to this list.
## 5. Processing Specification

1. **Sample Copy**: For each track, samples (video frames / audio frames) are copied as-is (byte sequences) to the new chunk layout. The sample content must not be touched in any way
2. **Rebuilding Sample Tables**: stts (timing), stsz (size), stsc/stco (layout), and stss (keyframes) are regenerated to match the new layout
3. **Preserving Timing**: ctts (B-frame display order offset) and the edit list (elst) are carried over / reconstructed so that the display timing matches the input. duration must conform to the definition established in probe v1 (the sum of elst's segment_duration, or the sum of stts if elst is absent)
4. **moov Placement**: By default (faststart), moov is placed before mdat. It is placed at the end only when `--no-faststart` is specified. Since all sample sizes are known in advance from the input's stsz, the size of moov can be determined beforehand, allowing the file to be written in a single pass (if an input is found that breaks this assumption, the implementation must switch to a method that uses a temporary file — this is explicitly noted as a branch point for implementation)
5. **Atomic Writing**: Output is written to a temporary file, and is moved to the final path only after passing validation (§7). No partial output file is left behind in the event of a failure midway
6. **Metadata**: Tags and chapters are carried over from the input to the output (confirmed as the v1 default; see branch 4 in §9)
---

## 6. Output Specification

### Media File

- MP4 container, including all tracks with the same codec, resolution, fps, sample rate, and channel count as the input

### Execution Report (stdout, format switched via `--format`)

A single document on par with the output structure of probe, which must include at least the following.

| Item | Content |
|---|---|
| `input` | Input path and a probe summary of the input (format, duration, number of streams) |
| `output` | Output path, file size, and whether faststart is applied (whether moov is at the front) |
| `streams[]` | Copy result for each track (codec, sample count, duration) |
| `verified` | Pass/fail of post-verification (§7) (boolean) |
| `checks[]` | Expected value, measured value, and pass/fail for each verification item |

A human-readable summary line (such as the `wrote` line in ffmpeg-skill) must not be included (as determined in Branch 6 of §9). The report must consist solely of structured data, and producing a human-readable summary is the responsibility of the caller.
---

## 7. Post-Execution Verification (Cross-Checking with In-House Probe)

Immediately after remuxing, the output file is read back through the engine's own probe, and the result is cross-checked against the probe result of the input. If even one item differs, the operation is treated as a "verification mismatch" and fails (see §8).

| Verification Item | Expected Value | Comparison rule |
|---|---|---|
| stream_count | Input probe's stream_count | Exact equality. |
| codec_type (per stream) | Corresponding input stream's codec_type | Exact string equality. |
| codec_name (per stream) | Corresponding input stream's codec_name | Exact string equality. |
| width / height (video, per stream) | Corresponding input stream's width/height | Exact integer equality. Option-valued; see missing-value rule (a). |
| sample_rate / channels (audio, per stream) | Corresponding input stream's sample_rate/channels | Exact integer equality. Option-valued; see missing-value rule (a). |
| duration (per stream) | Corresponding input stream's duration | Pass iff both absent, or both present and \|input − output\| ≤ 0.05s. See (a) and (b). |
| format.duration | Input probe's format.duration | Pass iff both absent, or both present and \|input − output\| ≤ 0.05s. See (a) and (b). |
| sample_count (per track) | Input track's sample_count | Exact equality. |
| payload digest (per track) | Digest over the input track's sample bytes | Exact equality against the digest over the output track's sample bytes. |
| mdat_payload_size | Sum of all sample sizes across all tracks | Exact equality against the actual total mdat payload bytes. |
| faststart | The placement requested for this remux (moov-before-mdat iff faststart was requested) | Exact match between requested placement and actual output layout. Checked in both modes, not only when faststart is requested. |
| output_size | Output file size > 0 | Pass iff output file size > 0. No relative/percentage tolerance; see (d). |
| avg_frame_rate, bit_rate | — | Not verification items in v1; see (c). |

(a) Missing-value rule. For the Option-valued per-stream fields (width, height, sample_rate, channels) and for the duration fields (per-stream duration and format.duration), presence/absence is evaluated before any numeric comparison: absent on both sides counts as a pass; absent on exactly one side (present on input and absent on output, or vice versa) counts as a fail.

(b) Duration tolerance. Duration comparisons (per-stream duration and format.duration) are performed on the binary64 floating-point values as parsed from the probe output, before any display-layer rounding is applied. The check passes iff |input_duration − output_duration| ≤ 0.05 seconds. This bound is inclusive and is an absolute tolerance, not a relative/percentage one.

(c) avg_frame_rate and bit_rate are not verification items in v1. Both are deterministic derivations of quantities that are already checked: bit_rate is determined by total sample bytes, which are fixed by the exact sample_count, payload digest, and mdat_payload_size checks together with duration (checked at ±0.05s); avg_frame_rate is determined by sample_count and duration. A direct comparison of these derived values would add no detection power beyond the checks already performed.

(d) output_size has no relative (percentage) tolerance; the sole requirement is output file size > 0. A relative size-tolerance guideline (e.g. ±5%) was considered and rejected: moov size legitimately varies with sample-table reconstruction (e.g. stco vs co64 width, box layout differences) independent of correctness, while any structural divergence between input and output is already detected exactly by the per-track payload checks (sample_count, payload digest, mdat_payload_size).

Verification keeps the responsibilities of probe (reading) and mux (writing) separate: it reads back what was written and confirms it, rather than having the writer declare `verified` on itself internally.
## 8. Error Classification

Failures are returned to stderr as a single line of JSON (with a trailing newline), in the following form:

```
{"error":{"code":"<code>","category":"<category>","message":"<human-readable description>"}}
```

- What is part of the contract is **category, code, and the exit code**. message is a human-readable description whose wording is not part of the contract (implementations may change it).
- The error categories and codes across the OMVA family are defined by the **OMVA Error Taxonomy Registry 0.1**. Per its §6, this section consists of (1) the codes remux references from the Registry, with their occurrence condition in remux, and (2) the codes remux newly defines in the Registry.

**1. Codes referenced from the Registry.** The categories and codes that remux returns are limited to the following (OMVA Error Taxonomy Registry 0.1, §4.1, §4.3, §4.4, §4.6). The occurrence condition of each code is defined, below, in the language of this component.

| category | code | Occurrence condition |
|---|---|---|
| io_error | file_not_found | The input does not exist |
| io_error | io_error | An I/O failure occurs during reading |
| io_error | output_exists | The output destination already exists and `--overwrite` is not specified |
| io_error | output_is_input | The output path is the same as the input path |
| io_error | write_failed | An I/O failure occurs during writing |
| unsupported_format | unsupported_format | The input is not MP4/MOV |
| unsupported_format | unsupported_track_type | A track of an unsupported type (such as subtitles) is included |
| unsupported_format | unsupported_combination | A sample entry (or mp4a object type) outside the normative list of §4.1 is present |
| unsupported_format | no_streams | No video or audio track is present |
| corrupt_file | truncated | The input is truncated partway through, or the declared range/length exceeds the end of the actual data |
| corrupt_file | invalid_header | A precondition on the header/structure does not hold |
| corrupt_file | missing_required_box | A box required by the format (such as moov) is not present |
| verification_failed | mismatch | One or more of the verification items in §7 did not match |

- Note (provision): the corrupt_file codes returned by this component are limited to the three codes above — `truncated` / `invalid_header` / `missing_required_box`. The MP3-specific `no_audio_frames` is never returned, per the migration work described in OMVA Error Taxonomy Registry 0.1, §7.
- Note (provision): in the case of a verification mismatch, the operation fails as `verification_failed` with exit code 1 (the exit code is unified to 1, per Decision D7 of the Registry). Because the output uses the temporary-file approach described in item 5 of §5, only output that passes verification is moved to the final path; therefore, in the event of a mismatch, no partial output file is left at the final path (the temporary file is discarded on mismatch).

**2. Codes newly defined in this specification.** Of the codes listed above, the following were introduced by this specification and are registered in the OMVA Error Taxonomy Registry 0.1 with remux as a user component: `output_exists`, `output_is_input`, `write_failed` (OMVA Error Taxonomy Registry 0.1, §4.1); `unsupported_combination`, `no_streams` (§4.3); `mismatch` (§4.6). This specification defines no other codes; the remaining codes listed above — `file_not_found`, `io_error` (§4.1); `unsupported_format`, `unsupported_track_type` (§4.3); `truncated`, `invalid_header`, `missing_required_box` (§4.4) — are references to codes introduced elsewhere in the OMVA family.

- Note: the other components of the OMVA family use additional categories and codes (such as `invalid_argument`); these are defined in the OMVA Error Taxonomy Registry 0.1 and are outside the contract of this specification.
---

## 9. Branching and Decisions in Judgment

Branches 1–4 and 6 are finalized as normative for v1 and have been reflected in the main text (the basis for finalization is the finalized behavior of the implementation and the decisions of the OMVA Error Taxonomy Registry (0.1)). Only branch 5 remains undecided.

1. **Form of the Entry Point (Finalized)**: A separate binary per component (`probe`, `remux`, …) is used. Consolidation into a single binary with subcommands will be addressed in a future consolidation phase together with the finalization of the product name, and is out of scope for this document
2. **Handling of Unsupported Track Types (e.g., Subtitle mov_text) (Finalized)**: In v1, any input containing even one track of an unsupported type fails with `unsupported_track_type`. Silently dropping such tracks is prohibited (a lesson learned from #397 of the existing skill), and "copying it but excluding it from verification" is also not done in v1
3. **Default for faststart (Finalized)**: The default is faststart (placing moov before mdat). It is placed at the end only when `--no-faststart` is specified
4. **Scope of Metadata and Chapter Carryover (Finalized)**: Tags and chapters are carried over. The reading required for carryover is included in the responsibilities of the probe side
5. **Scope of Repair (Undecided)**: Whether to include in v1 the equivalent of `export.py --preset copy --repair`'s "skip-and-rescue of corrupted input." If included, a design that does not conflict with the corruption determination (§4) (specifying how corrupted an input must be to be rescued, and reporting what was discarded) is separately required. The main text (§2, §4) is written on the premise that repair is not included, and until this branch is decided, repair is not performed
6. **Behavior on Verification Mismatch (Finalized)**: The exit code is unified to 1 (Registry decision D7; the type of failure is distinguished by category / code). Because the output file uses the temporary-file approach (item 5 of §5) and is moved to the final path only after passing verification, the output file never remains at the final path in the event of a mismatch. No human-oriented summary line is placed in the report (§6)
## 10. Testing Perspectives (Acceptance Criteria Used During Implementation)

- Reuse the verification method established in probe: for samples generated with ffmpeg (H.264+AAC with B-frames, multiple audio tracks, VFR source material), the probe results before and after remux must satisfy the table in §7
- Include reproduction cases from external issues in the regression tests: the second track must not be dropped when there are multiple audio tracks (the type of #397), and moov must come first when faststart is specified (the type of #275)
- Error cases: a nonexistent file, a non-MP4 file, an MP4 that is truncated partway through, and an existing output destination (without `--overwrite`) must be returned according to the classification in §8
- Cross-checking against ffprobe (the output must be readable not only by our own probe but also by ffprobe, and the main fields must match) must be included as a passing condition
- §4.1 list reproduction: verify that a listed combination (e.g. `avc1` video + `mp4a`/AAC audio) passes the §4 storability check, and that an unlisted sample entry (e.g. a ProRes video sample entry, a PCM audio sample entry, or `mp4a` with an `objectTypeIndication` other than `0x40`/`0x6B`/`0x69`) is rejected with `unsupported_combination` before any writing occurs.
---

## Change History

- v0.2 correction (2026-12-09): §8 restructured into the Registry §6 two-part form (part 1: codes referenced from the OMVA Error Taxonomy Registry with their occurrence conditions in remux; part 2: the six codes this specification introduces — output_exists, output_is_input, write_failed, unsupported_combination, no_streams, mismatch); unified the registry name to "OMVA Error Taxonomy Registry" throughout the normative text (previously inconsistent with "Error Classification Registry" in places); no code, category, or occurrence condition changed, and no implementation change is required. This completes the Registry §7 migration for this specification.

- v0.2 correction (2026-12-08): §7 (verification) rewritten so every comparison rule is normative: exact-equality items are enumerated explicitly (stream_count; per-stream codec_type/codec_name; video width/height; audio sample_rate/channels; per-track sample_count and payload digest, and total mdat_payload_size); the duration tolerance (per-stream duration and format.duration) is fixed at 0.05 seconds absolute, compared on the parsed values before display rounding; the missing-value comparison rule is defined (absent on both sides passes, absent on exactly one side fails); avg_frame_rate and bit_rate are removed as verification items, with rationale that both are deterministic derivations of quantities already checked exactly or by tolerance; the ±5% output-file-size guideline is replaced by an output_size > 0 rule, with rationale that moov size legitimately varies with sample-table reconstruction while structural divergence is already caught exactly by the per-track payload checks; faststart placement is stated to be checked in both modes, not only when faststart is requested. No implementation change was required — the specification now states the rules already implemented by verify().
- v0.2 correction (2026-12-08): Added the §4.1 normative storable-combination list (issue #17); aligned the §8 `unsupported_combination` row with §4.1; added §10 reproduction cases for listed/unlisted combinations; the reference implementation now enforces the full list (not just the first stsd entry) during the pre-check, before any writing.
- v0.2 (2026-12-07): Addressed Fable review findings #12 and #31, and migrated to the OMVA Error Classification Registry (0.1). Branch 2 in §9 (track types are rejected with `unsupported_track_type`), Branch 3 (faststart default ON), Branch 4 (tags and chapters are carried over), and Branch 6 (the exit code is unified to 1; due to the temporary file approach, output from a mismatch does not remain in the final pass, and no summary line is emitted) have been finalized as the normative behavior for v1 and reflected in the main text (§2–§6, §8). Branch 1 (per-component binaries) has also been determined as the finalized implementation form, leaving only Branch 5 (repair) undecided. The corrupt_file entries in §8 have been revised into a complete enumeration (`truncated` / `invalid_header` / `missing_required_box`), and `unsupported_track_type` has been added.
- v0.1 (2026-12-05): Initial version (draft)
