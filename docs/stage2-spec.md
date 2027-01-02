# Phase 2, First Component "remux" Specification Draft (v0.10)

Created 2026-12-05, revised 2026-12-07 (v0.2), 2026-12-23 (v0.3), 2026-12-24 (v0.4), 2026-12-25 (v0.5), 2027-01-01 (v0.8) and 2027-01-02 (v0.10). The subject is **remux (stream-copy remultiplexing)**, selected as the top candidate for Phase 2 in the inventory ("Video Editing Engine: Inventory and Prioritization of Operations"). This document is a design-level specification and does not include implementation.
## 1. Purpose and Positioning of the Component

- Role: Copies all streams of the input media sample by sample, without decoding or encoding, and re-wraps them correctly into an MP4 container for output
- Positioning: This is the minimal implementation of the cross-cutting component "write out (mux)" in the overall design, and serves as the foundation for Stage 2 (cut, extract, concatenate). Reading, writing and exit verification are shared by remux, cut, extract and join and are stated in movie-model-spec.md
- Existing Counterpart: `export.py --preset copy` (including `--repair`) in ffmpeg-skill
- Correspondence with Design Philosophy: Inputs are measured and validated before anything is written (Philosophy 1, 2), and the written file is read back and compared with the input (Philosophy 3). Failures are classified and returned (Philosophy 4)
## 2. Scope

### In Scope (v1)

- Input containers: MP4 / MOV, Matroska and WebM (movie-model-spec.md §3.6), MPEG transport streams (mpegts-spec.md) and those of containers-spec.md, with the samples described in the sample tables or in movie fragments
- Output container: MP4 only. The output of a QuickTime file (MOV) keeps the brand and the sample entries of QuickTime (movie-model-spec.md §12-5)
- Streams: all tracks are copied: video, audio, subtitles, chapters, timecodes and timed metadata ("no silent dropping" is the contract. If a track is to be dropped, an error must always be raised)
- Support for faststart (placing moov before mdat)
- Whether to include resilient skipping for corrupted input is subject to a decision (branch 5 in §9)

### Out of Scope (v1)

- Any conversion involving re-encoding (the domain of stage 4)
- Input and output formats other than MP4, MOV, Matroska, WebM, MPEG transport streams and those of containers-spec.md
- Extraction of a time range (the domain of cut; this component only copies the entire range)
- Processing that requires decoding (WAV extraction, frame extraction, etc.)
---

## 3. Invocation Interface (CLI)

The CLI conforms to the probe v1 convention (`probe [--format json|xml|csv] <file>`, with errors output as structured JSON to stderr and exit code 1).

```
remux [--format json|xml|csv] [--faststart | --no-faststart] [--overwrite] [--without <track>[,<track>...]] [--input-rate <rate>] <input> --output <output>
```

| Argument | Required | Description |
|---|---|---|
| `<input>` | ○ | Input file path (MP4, MOV, MKV, WebM, MPEG-TS, or a format of containers-spec.md §3) |
| `--output <path>` | ○ | Output file path. A name that ends with .mkv, .mka, .mks, .mk3d or .webm leads to a Matroska or WebM file (matroska-spec.md §8), one of containers-spec.md §8 and §9, such as .ts, .avi or .h264, to a file of that format, and any other to an MP4 file. A path identical to the input is always rejected |
| `--format json\|xml\|csv` | | Format of the execution report. Defaults to json (same as probe) |
| `--faststart` | | Places moov at the beginning. The default is faststart, so moov is placed at the beginning even if this is not specified (confirmed in Branch 3 of §9) |
| `--no-faststart` | | Places moov at the end |
| `--overwrite` | | Allows overwriting if the output destination already exists. Without this flag, the operation fails if the destination already exists (§6) |
| `--without <track>[,<track>...]` | | Leaves out the tracks with these numbers, which count from 0 as in the report of probe. Without this argument a track is never left out. The report does not list these tracks under `not_carried_over`, because leaving them out was the request. If no other track of the same kind is enabled, the first one that is left becomes enabled, because players would show none |
| `--input-rate <rate>` | | The pictures per second of a stream without a container that does not state them: 25, 29.97, or 30000/1001. 23.976, 29.97, 59.94 and 119.88 mean the fractions with 1001 (containers-spec.md §9) |

In v1, each component is implemented as a separate binary (confirmed in Branch 1 of §9). Integration into a single binary is addressed in a future integration phase. In this document, `remux` is used as the component name.
## 4. Input Types (Pre-Execution Contract Check)

Before anything is written, this component reads the input by the rules of movie-model-spec.md §3. If one of the following conditions is not met, it fails without writing.

| Check | Condition | Classification on Failure |
|---|---|---|
| File Existence | The input exists and can be read | `io_error / file_not_found` |
| Container Determination | Is one of the containers of §2 | `unsupported_format / unsupported_format` |
| Corruption Determination | The conditions of movie-model-spec.md §3 hold: every box ends inside the file, all tables of a track describe the same samples, and every sample lies inside the file | One of `corrupt_file / truncated`, `invalid_header`, or `missing_required_box` (the `corrupt_file` returned by this component is limited to these 3 codes. §8) |
| Presence of Streams | There is at least one video or audio track | `unsupported_format / no_streams` (newly added) |
| Place of the Media | The media lies in the file itself | `unsupported_format / external_media_data` |
| Track Type | All tracks are of a type that can be copied (movie-model-spec.md §5.1) | `unsupported_format / unsupported_track_type` |
| Presence of Samples | At least one track has a sample (an initialization segment has none) | `unsupported_format / no_samples` |
| Storability | The file is not encrypted, and the packets of its sound hold one frame each (§4.1) | `unsupported_format / unsupported_combination` (newly added) |
| Playback Speed | If the input is fragmented, no track plays a part at another speed (movie-model-spec.md §5.1) | `unsupported_format / unsupported_edit_list` |
| Repeated Parts | No edit list repeats the media too often (movie-model-spec.md §4.4) | `unsupported_format / unsupported_edit_list` |
| Output Destination | The output path differs from the input | `io_error / output_is_input` (newly added) |
| | The output does not already exist, or `--overwrite` is specified | `io_error / output_exists` (newly added) |

If the input contains a track type that is not supported (such as a hint track), it must not be silently dropped; processing must fail with `unsupported_track_type` (§4; finalized in branch 2 of §9).

### 4.1 Storability

The codec of a track is not examined. The samples are copied byte by byte together with their sample entry, and the output belongs to the same container family as the input (movie-model-spec.md §5.4). An entry that is right in the input is therefore right in the output, also if this component does not know the codec. What cannot be stored is what the writer does not rebuild (movie-model-spec.md §5.1):

- encrypted tracks (sample entries `encv`, `enca`, `encs`, `enct`)
- sound whose packets hold more than one frame

Both fail with `unsupported_format` / `unsupported_combination`.
## 5. Processing Specification

1. **Sample Copy**: For each track, samples (video frames / audio frames) are copied as-is (byte sequences) to the new chunk layout. The sample content must not be touched in any way
2. **Rebuilding Sample Tables**: The tables are written from the samples that were read, and state for each sample the same size, duration, composition offset, sync flag and sample entry as the input (movie-model-spec.md §5.2)
3. **Preserving Timing**: The output plays every sample at the time at which the input plays it. If the input is not fragmented, the edit list is copied byte by byte; otherwise it is written anew (movie-model-spec.md §5.3). The duration of a track is the time for which it plays media, the duration of the file the latest time at which a track plays something
4. **moov Placement**: By default (faststart), moov is placed before mdat. It is placed at the end only when `--no-faststart` is specified. Since all sample sizes are known in advance, the size of moov is determined beforehand and the file is written in a single pass
5. **Atomic Writing**: Output is written to a temporary file, and is moved to the final path only after passing validation (§7). No partial output file is left behind in the event of a failure midway (movie-model-spec.md §5.6)
6. **Metadata**: Tags and chapters are carried over from the input to the output (confirmed as the v1 default; see branch 4 in §9), and so is every other box whose content stays valid. What is not carried over is named in the report (movie-model-spec.md §5.4)
---

## 6. Output Specification

### Media File

- MP4 container, including all tracks with the same codec, resolution, fps, sample rate, and channel count as the input

### Execution Report (stdout, format switched via `--format`)

A single document on par with the output structure of probe, which must include at least the following.

| Item | Content |
|---|---|
| `input` | Input path, format, duration, size, number of streams, `start_time` and `unreferenced_media_bytes` (movie-model-spec.md §7) |
| `output` | Output path, file size, and whether faststart is applied (whether moov is at the front) |
| `streams[]` | Copy result for each track (codec, sample count, duration) |
| `not_carried_over` | Paths of the boxes of the input that are not in the output (movie-model-spec.md §7) |
| `verified` | Pass/fail of post-verification (§7) (boolean) |
| `checks[]` | Expected value, measured value, and pass/fail for each verification item |

A human-readable summary line (such as the `wrote` line in ffmpeg-skill) must not be included (as determined in Branch 6 of §9). The report must consist solely of structured data, and producing a human-readable summary is the responsibility of the caller.
---

## 7. Exit Verification

The written file is opened anew before it gets the name of the output, read by the same rules as the input, and compared with it. If even one check fails, the operation is treated as a "verification mismatch" and fails (see §8). The rules of the checks are stated in movie-model-spec.md §6. In the report, i is the number of the track, and the checks have these names:

| Check | Rule |
|---|---|
| `stream_count` | Exact equality |
| `stream{i}.codec_type`, `stream{i}.codec_name` | Exact string equality |
| `stream{i}.width`, `stream{i}.height` (video), `stream{i}.sample_rate`, `stream{i}.channels` (audio) | Exact integer equality. A value that is missing in the input must be missing in the output |
| `track{i}.sample_count` | Exact equality |
| `track{i}.payload_digest` | Equal digests over all samples. The bytes of the output are read at the positions that its own tables state |
| `track{i}.sample_table` | Every sample has the size, duration, composition offset, sync flag, sample entry, `sdtp` byte and sample groups of the input |
| `track{i}.presentation` | Every sample is played at the same time as in the input |
| `track{i}.sample_entries` | `stsd` has the bytes of the input |
| `stream{i}.duration`, `format.duration` | \|input − output\| ≤ 0.05 s, see (a) |
| `header_times`, `box_versions`, `file_type`, `carried_boxes` | movie-model-spec.md §6 |
| `mdat_payload_size` | The payload of mdat equals the sum of all sample sizes |
| `faststart` | moov lies before mdat exactly if this was requested. Checked in both modes |
| `output_size` | The file has as many bytes as were written |

(a) The tolerance of the durations is absolute and inclusive. It does not limit what is found: `presentation` compares the time of every sample, and `header_times` the durations in the headers, without this tolerance.

(b) avg_frame_rate and bit_rate are not verification items. Both follow from the number, sizes and durations of the samples, which are compared exactly.

The writer does not declare `verified` on itself: no value that it computed for the output takes part in the comparison. The verification and the reading of the input use the same reader. A rule of the file format that this reader misunderstands is therefore not found here but by the tests with independent readers (§10).
## 8. Error Classification

Failures are returned to stderr as a single line of JSON (with a trailing newline), in the following form:

```
{"error":{"code":"<code>","category":"<category>","message":"<human-readable description>"}}
```

An error can have an additional field `details`, an object: for `unsupported_track_type` the tracks of the input, for `mismatch` the failed checks with the expected and the actual value.

- What is part of the contract is **category, code, and the exit code**. message is a human-readable description whose wording is not part of the contract (implementations may change it).
- The error categories and codes across the OMVA family are defined by the **OMVA Error Taxonomy Registry 0.4**. Per its §6, this section consists of (1) the codes remux references from the Registry, with their occurrence condition in remux, and (2) the codes remux newly defines in the Registry.

**1. Codes referenced from the Registry.** The categories and codes that remux returns are limited to the following (OMVA Error Taxonomy Registry 0.4, §4.1, §4.3, §4.4, §4.6). The occurrence condition of each code is defined, below, in the language of this component.

| category | code | Occurrence condition |
|---|---|---|
| io_error | file_not_found | The input does not exist |
| io_error | io_error | An I/O failure occurs during reading |
| io_error | output_exists | The output destination already exists and `--overwrite` is not specified |
| io_error | output_is_input | The output path is the same as the input path |
| io_error | write_failed | An I/O failure occurs during writing |
| unsupported_format | unsupported_format | The input is not MP4/MOV, has a compressed moov, or needs a time that no field can state |
| unsupported_format | unsupported_track_type | A track of an unsupported type (such as a hint track) is included |
| unsupported_format | unsupported_combination | The file is encrypted, or packets of its sound hold more than one frame (§4.1). A Matroska file has parts that a movie cannot state (matroska-spec.md §3, §4, §6) |
| unsupported_format | unsupported_codec | A track of a Matroska file has a codec that MP4 has no sample entry for (matroska-spec.md §5), and `--without` does not leave it out. The message has the argument that does |
| invalid_argument | track_out_of_range | `--without` has a number that no track has |
| invalid_argument | invalid_request | `--without` leaves out every track, or `--input-rate` is given for a file that states its times |
| unsupported_format | missing_frame_rate | A stream without a container does not state its pictures per second, and `--input-rate` does not either |
| unsupported_format | no_streams | No video or audio track is present |
| unsupported_format | no_samples | No track has a sample |
| unsupported_format | external_media_data | The media of a track lies in another file |
| unsupported_format | unsupported_edit_list | The input is fragmented and plays a part of a track at another speed, or an edit list repeats the media too often |
| corrupt_file | truncated | The input is truncated partway through, or the declared range/length exceeds the end of the actual data |
| corrupt_file | invalid_header | A precondition on the header/structure does not hold |
| corrupt_file | missing_required_box | A box required by the format (such as moov) is not present |
| verification_failed | mismatch | One or more of the checks in §7 did not match, or the written file cannot be read |

- Note (provision): the corrupt_file codes returned by this component are limited to the three codes above — `truncated` / `invalid_header` / `missing_required_box`. The MP3-specific `no_audio_frames` is never returned, per the migration work described in OMVA Error Taxonomy Registry 0.4, §7.
- Note (provision): in the case of a verification mismatch, the operation fails as `verification_failed` with exit code 1 (the exit code is unified to 1, per Decision D7 of the Registry). Because the output uses the temporary-file approach described in item 5 of §5, only output that passes verification is moved to the final path; therefore, in the event of a mismatch, no partial output file is left at the final path (the temporary file is discarded on mismatch).

**2. Codes newly defined in this specification.** Of the codes listed above, the following were introduced by this specification and are registered in the OMVA Error Taxonomy Registry 0.4 with remux as a user component: `output_exists`, `output_is_input`, `write_failed` (OMVA Error Taxonomy Registry 0.4, §4.1); `unsupported_combination`, `no_streams` (§4.3); `mismatch` (§4.6). This specification defines no other codes; the remaining codes listed above — `file_not_found`, `io_error` (§4.1); `unsupported_format`, `unsupported_track_type`, `no_samples`, `external_media_data`, `unsupported_edit_list` (§4.3); `truncated`, `invalid_header`, `missing_required_box` (§4.4) — are references to codes introduced elsewhere in the OMVA family.

- Note: the other components of the OMVA family use additional categories and codes; these are defined in the OMVA Error Taxonomy Registry 0.4 and are outside the contract of this specification.
---

## 9. Branching and Decisions in Judgment

Branches 1–4 and 6 are finalized as normative for v1 and have been reflected in the main text (the basis for finalization is the finalized behavior of the implementation and the decisions of the OMVA Error Taxonomy Registry (0.1)). Only branch 5 remains undecided.

1. **Form of the Entry Point (Finalized)**: A separate binary per component (`probe`, `remux`, …) is used. Consolidation into a single binary with subcommands will be addressed in a future consolidation phase together with the finalization of the product name, and is out of scope for this document
2. **Handling of Unsupported Track Types (Finalized; since v0.5 subtitles are supported)**: In v1, any input containing even one track of an unsupported type fails with `unsupported_track_type`. Silently dropping such tracks is prohibited (a lesson learned from #397 of the existing skill), and "copying it but excluding it from verification" is also not done in v1
3. **Default for faststart (Finalized)**: The default is faststart (placing moov before mdat). It is placed at the end only when `--no-faststart` is specified
4. **Scope of Metadata and Chapter Carryover (Finalized)**: Tags and chapters are carried over. The rules, box by box, are in movie-model-spec.md §5.4
5. **Scope of Repair (Undecided)**: Whether to include in v1 the equivalent of `export.py --preset copy --repair`'s "skip-and-rescue of corrupted input." If included, a design that does not conflict with the corruption determination (§4) (specifying how corrupted an input must be to be rescued, and reporting what was discarded) is separately required. The main text (§2, §4) is written on the premise that repair is not included, and until this branch is decided, repair is not performed
6. **Behavior on Verification Mismatch (Finalized)**: The exit code is unified to 1 (Registry decision D7; the type of failure is distinguished by category / code). Because the output file uses the temporary-file approach (item 5 of §5) and is moved to the final path only after passing verification, the output file never remains at the final path in the event of a mismatch. No human-oriented summary line is placed in the report (§6)
## 10. Testing Perspectives (Acceptance Criteria Used During Implementation)

- Reuse the verification method established in probe: for samples generated with ffmpeg (H.264+AAC with B-frames, multiple audio tracks, VFR source material), all checks of §7 must pass
- Include reproduction cases from external issues in the regression tests: the second track must not be dropped when there are multiple audio tracks (the type of #397), and moov must come first when faststart is specified (the type of #275)
- Error cases: a nonexistent file, a non-MP4 file, an MP4 that is truncated partway through, and an existing output destination (without `--overwrite`) must be returned according to the classification in §8
- Cross-checking against ffprobe (the output must be readable not only by our own probe but also by ffprobe, and the main fields must match) must be included as a passing condition. The packets (bytes, decode and presentation times) of input and output are compared with a reader that does not derive from ffmpeg as well
- Fragmented inputs, planted writer defects, damaged files and long durations: movie-model-spec.md §10
- §4.1: ProRes with uncompressed sound in a QuickTime file, and a file with subtitles, chapters and a timecode, are copied unchanged. An encrypted track is rejected with `unsupported_combination`, and a hint track with `unsupported_track_type`, before any writing occurs.

## 11. Comparison with ffmpeg

Measured with ffmpeg 9.1 (`-map 0 -c copy -movflags +faststart`) on 2026-12-23. The judges are mp4box.js 2.6.0 and GStreamer 1.24.2 for the times, and the digests of the packets.

- **Better: sound with several edits.** The output of join has one edit per input in its sound track. ffmpeg copies the packets around each joint more than once: the 2,620 AAC packets of a join of 20 clips become 3,437. Decoded by ffmpeg itself, they give 3,517,644 samples instead of 2,661,580, 19 seconds too much. ffmpeg prints warnings and ends with exit code 0. The output of remux has the packets and the edit list of the input
- **Better: fragmented files with negative composition offsets** (written by ffmpeg with `-movflags cmaf`). In the output of ffmpeg the video starts one picture (33 ms) later against the sound than in the input. In that of remux it does not
- **Better: what is left behind.** Four boxes were added to a file: `uuid`, `emsg`, `udta/XMP_`, and an unknown box in `udta`. ffmpeg dropped all four without a message. remux copied three and named `emsg` in the report
- **Better: verification.** ffmpeg does not read back what it wrote
- **Better: all tracks are copied by default** (measured on 2026-12-25). Without `-map 0`, ffmpeg takes one video and one audio track. A second audio track and a subtitle track are missing in its output, with exit code 0 and no message. It replaces the timecode track of a camera with a new one
- **Not better: what can be read.** ffmpeg reads many more containers
- **Not better: MOV to MP4.** ffmpeg rewrites the sample entries of QuickTime to those of MP4. remux keeps them (movie-model-spec.md §12-5)
- **Slower:** a file of 4.4 GB took 7.8 seconds, with ffmpeg 4.0 seconds. The exit verification reads everything once more
---

## Change History

- v0.10 (2027-01-02): streams without a container are read and written, and `--input-rate` states their rate (containers-spec.md §9)
- v0.9 (2027-01-02): 12 further formats are written (containers-spec.md §8)
- v0.8 (2027-01-01): MPEG transport streams are read (mpegts-spec.md)
- v0.7 (2027-01-01): the name of the output decides whether an MP4, a Matroska or a WebM file is written
- v0.6 (2027-01-01): Matroska and WebM files are read (movie-model-spec.md v0.8). `--without` leaves out tracks on request
- v0.5 (2026-12-25): follows movie-model-spec.md v0.7. Subtitles, chapters, timecodes and timed metadata are copied. The list of combinations of §4.1 is gone. It was made for a remux that turns one container into another. This one keeps the container family, so that what is right in the input is right in the output, and the list only refused valid files: uncompressed sound and ProRes in QuickTime files, Opus, FLAC and ALAC in MP4
- v0.4 (2026-12-24): follows movie-model-spec.md v0.4. An edit list that repeats the media millions of times is refused (§4.4 there). If a fragmented input states where AAC begins, so does the output, in the way that Apple's software requires (§5.3 there). The report states the length of the recording for a file with `iTunSMPB`. For inputs that are not fragmented, the output stays the same byte by byte, with one exception: if the item stands beside an edit of length 0, the lengths in `mvhd` and `tkhd` become that of the recording
- v0.3 (2026-12-23): Reading, writing and exit verification are now stated in movie-model-spec.md, which cut, extract and join use as well. Fragmented files are read (until v0.2 the output was empty and `verified` was true). The exit verification reads the written file itself: until v0.2 the payload digest was computed from the bytes on their way to the file, so wrong sample positions passed. New checks `sample_table`, `presentation`, `sample_entries`, `header_times`, `box_versions`, `file_type` and `carried_boxes`; `output_size` compares with the number of bytes written. The report states `start_time`, `unreferenced_media_bytes` and `not_carried_over`. New errors `no_samples`, `external_media_data` and `unsupported_edit_list`, and the field `details`. §11 added. Version of the registry: 0.4
- v0.2 correction (2026-12-09): §8 restructured into the Registry §6 two-part form (part 1: codes referenced from the OMVA Error Taxonomy Registry with their occurrence conditions in remux; part 2: the six codes this specification introduces — output_exists, output_is_input, write_failed, unsupported_combination, no_streams, mismatch); unified the registry name to "OMVA Error Taxonomy Registry" throughout the normative text (previously inconsistent with "Error Classification Registry" in places); no code, category, or occurrence condition changed, and no implementation change is required. This completes the Registry §7 migration for this specification.

- v0.2 correction (2026-12-08): §7 (verification) rewritten so every comparison rule is normative: exact-equality items are enumerated explicitly (stream_count; per-stream codec_type/codec_name; video width/height; audio sample_rate/channels; per-track sample_count and payload digest, and total mdat_payload_size); the duration tolerance (per-stream duration and format.duration) is fixed at 0.05 seconds absolute, compared on the parsed values before display rounding; the missing-value comparison rule is defined (absent on both sides passes, absent on exactly one side fails); avg_frame_rate and bit_rate are removed as verification items, with rationale that both are deterministic derivations of quantities already checked exactly or by tolerance; the ±5% output-file-size guideline is replaced by an output_size > 0 rule, with rationale that moov size legitimately varies with sample-table reconstruction while structural divergence is already caught exactly by the per-track payload checks; faststart placement is stated to be checked in both modes, not only when faststart is requested. No implementation change was required — the specification now states the rules already implemented by verify().
- v0.2 correction (2026-12-08): Added the §4.1 normative storable-combination list (issue #17); aligned the §8 `unsupported_combination` row with §4.1; added §10 reproduction cases for listed/unlisted combinations; the reference implementation now enforces the full list (not just the first stsd entry) during the pre-check, before any writing.
- v0.2 (2026-12-07): Addressed Fable review findings #12 and #31, and migrated to the OMVA Error Classification Registry (0.1). Branch 2 in §9 (track types are rejected with `unsupported_track_type`), Branch 3 (faststart default ON), Branch 4 (tags and chapters are carried over), and Branch 6 (the exit code is unified to 1; due to the temporary file approach, output from a mismatch does not remain in the final pass, and no summary line is emitted) have been finalized as the normative behavior for v1 and reflected in the main text (§2–§6, §8). Branch 1 (per-component binaries) has also been determined as the finalized implementation form, leaving only Branch 5 (repair) undecided. The corrupt_file entries in §8 have been revised into a complete enumeration (`truncated` / `invalid_header` / `missing_required_box`), and `unsupported_track_type` has been added.
- v0.1 (2026-12-05): Initial version (draft)
