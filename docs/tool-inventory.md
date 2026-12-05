# Video Editing Engine: Inventory of Operations and Priorities (v0.1)

Created on 2026-12-05. Following the stage structure of the prerequisite document "Video Editing Engine: Overall Design (v0.1 draft)", this document classifies all of the tools in the existing ffmpeg-skill (kajisho5/ffmpeg-skill) and ranks the candidates for building in-house for Stage 2, "Cut / Extract".

## 1. How the Tool List Was Obtained and the Number of Tools

- Source: the `scripts/` directory of the GitHub repository `kajisho5/ffmpeg-skill` (as of 2026-12-05, commit a2856cb). Read-only.
- Counting the non-underscore `.py` files directly under `scripts/` gives **42**. This inventory treats these as the "42 tools".
- Files with an underscore (`_contract.py`, `_smartcut.py`, `_ass_overlay.py`, `_platforms.py`, `_review.py`, `_common/`) are internal infrastructure and are not included in the tool count.
- Note: the body of SKILL.md contains the description "the 41 scripts", and the repository's own Issue #850 is tracking the "inconsistency in the stated number of tools". The actual number of files is 42, and this inventory treats the actual number as correct.

## 2. Stage Classification of All 42 Tools

The stages follow the definitions in the overall design: Stage 1 = Read / Stage 2 = Cut / Extract / Stage 3 = Measure / Adjust / Stage 4 = Convert / Cross-cutting = Write out (mux). One primary classification is assigned, and where a tool partially spans another stage, that is noted in the remarks.

### Stage 1: Read (8)

| Tool | Role | Remarks |
|---|---|---|
| probe | Returns the measured values of the source material | The in-house probe v1 already covers this (the finished product of Stage 1) |
| check | Delivery specification check (by platform) | Also has an aspect of the cross-cutting "verification" |
| look | Generates a tile image sheet and passes it for visual inspection | Uses frame extraction internally, but its purpose is "reading" |
| report | Detailed media report | |
| scenes | Scene detection, highlight extraction, and speech position search | Analysis only (does not write) |
| cropdetect | Detection of black bars | Analysis only |
| metadata | Reading of metadata (tags) | The rewriting side is closer to Stage 2 (copy + tag replacement) |
| verify | Verification of execution results | Dedicated to the cross-cutting "verification" |

### Stage 3: Measure / Adjust (6)

| Tool | Role | Remarks |
|---|---|---|
| loudness | Loudness measurement and normalization | Normalization has both a copy-pass path and a re-encoding path |
| silence | Detection and removal of silent sections | Detection is Stage 3; the writing out of the removal incorporates Stage 2 concatenation |
| sync | Measurement and correction of audio synchronization offset (replacement and drift correction) | |
| multicam | Synchronization measurement between multiple cameras | |
| stabilize | Measurement of camera shake | Also treated as one of the measuring tools in SKILL.md |
| waveform | Analysis and visualization of audio waveforms | |

### Stage 2: Cut / Extract (2 + partial matches)

| Tool | Role | Remarks |
|---|---|---|
| cut | Cutting out by time specification (copy / high precision) | The core of Stage 2. Supports segment specification, deletion, word-level operation, and beat snapping |
| join | Concatenation of multiple clips | The `--copy --transition none` path is stream copy + mux |

Tools that partially correspond to Stage 2:

| Tool | The part that corresponds to Stage 2 |
|---|---|
| audio | Extraction to an audio file (`audio.py in.mp4 -o in.wav`). However, most of the tool is audio processing, and its primary classification is Stage 4 |
| export | The `copy` preset (remux / repair). Its primary classification is the cross-cutting "Write out" |
| caption | `--mode mux` (multiplexing subtitles as soft subtitles). Its primary classification is Stage 4 |
| metadata | Tag rewriting (stream copy + tag replacement) |
| sequence | The frame extraction side (decoding is required, as described below) |

### Cross-cutting: Write out (mux) (3)

| Tool | Role | Remarks |
|---|---|---|
| export | Preset export (YouTube/Reels/GIF/ProRes, etc.) | The copy preset is remux itself. The other presets include Stage 4 conversion |
| render | Integrated rendering of multiple stages by project / template, and timeline export (XML/FCPXML) | Orchestration layer |
| caption | Its primary classification is Stage 4 (burn-in). Only the mux mode is cross-cutting | |

### Stage 4: Convert (22)

| Tool | Role |
|---|---|
| fit | Aspect conversion (crop/pad/blur), duration matching (trim/speed), and fades |
| crop | Cropping (integration into fit has been designed in #683) |
| pad | Addition of black bars and margins |
| color | Color conversion (HDR→SDR, LUT application, DoVi processing) |
| deinterlace | Deinterlacing |
| denoise | Video noise removal |
| overlay | Logo, PiP, and chroma key compositing |
| graphics | Compositing of graphics such as lower thirds |
| grid | Split-screen layout |
| broll | Insertion of B-roll (segment replacement) |
| insert | Insertion of clips and still images |
| redact | Mosaic and blurring |
| sphere | Conversion of 360-degree video |
| straighten | Tilt correction |
| background | Generation and replacement of background canvases |
| reverse | Reverse playback (decoding + re-encoding required) |
| speedramp | Speed ramping |
| loop | Looping |
| freeze | Generation of frame-freeze sections (extraction + re-encoding) |
| proxy | Generation of proxies (low-resolution versions) |
| audio | Audio processing (cleanup, music mixing, ducking, panning, EQ, limiter, etc.) |
| sequence | Conversion between image sequences and video (encoding / decoding required) |

### Cross-cutting: Execution Infrastructure (1)

| Tool | Role |
|---|---|
| batch | Batch execution by folder (recipes + parallel jobs) |

Total: 8 + 6 + 2 + 3 + 22 + 1 = 42.

## 3. Difficulty and Ranking of the Stage 2 Candidates for In-house Implementation

Evaluation axes: (a) whether it can be done without re-encoding; (b) whether a container writer (mux writer) is needed and its scope; (c) whether codec decoding/encoding is needed (whether it touches the design policy of "not holding codec implementations"); (d) clues to demand.

### 1st: remux (stream-copy remultiplexing)

- Corresponding existing operation: `export.py --preset copy` (including the repair option `--repair`), and the copy passes of loudness and others
- Re-encoding: none. Copies all streams on a per-sample basis and rewrites the MP4 container (including faststart support)
- Difficulty: **Low to medium**. It uses the full set of mux writer functions (sample table reconstruction, chunk placement, moov generation), but because there is no sample-range selection logic, it is simpler than cut
- Positioning: this is the component that the overall design explicitly states is "the foundation that mux becomes necessary at the same time as Stage 2", and it is the prerequisite for cut, extraction, and concatenation alike. Entering the "first component" of Stage 2 from this foundation is consistent with the design
- Clues to demand: Issue #275 (template output is not faststart, and the loudness copy pass lacks `-movflags`), #762 (a group of defects around output containers: loss of seeking in FLV, missing duration in NUT, insufficient audio when copy-cutting into MPEG-TS)

### 2nd: cut (stream-copy cutting with keyframe alignment)

- Corresponding existing operation: the copy path of `cut.py` (including `--segments` and `--remove`)
- Re-encoding: none (when keyframe-aligned). The high-precision mode (`--accurate`) requires re-encoding at the beginning, so it is outside the scope of in-house implementation, and only the copy path is targeted
- Difficulty: **Medium**. To the remux writer are added "selection of the sample range", "reconstruction of the edit list (elst)", and "handling of the start offset". This is the crux of accuracy
- Clues to demand: the thickest in Stage 2. #397 (copy cutting silently drops the second audio track — external report), #336 (with `cut --accurate`, the video starts 21ms late — external report), #316 (`--segments` hangs — external report), #611 (a usage consultation: "I want to clip 30 videos to 30 seconds" — external). "Silently dropping" and "silently shifting" occur repeatedly, and this is the area where the philosophy of the overall design (explicit contracts and post-execution verification) is most effective

### 3rd: Audio extraction (stream copy from MP4 to M4A)

- Corresponding existing operation: the range of the extraction in `audio.py` that can be done by copying (AAC → M4A)
- Re-encoding: none. Extraction to WAV requires decoding, so it is outside the scope
- Difficulty: **Low**. The target is only the audio track, and once the remux writer is complete, the additional cost is small
- Clues to demand: no direct Issue is found (as described below, there is no usage data). The ranking was assigned based on difficulty and the degree of reuse of the foundation

### 4th: join (stream-copy concatenation)

- Corresponding existing operation: `join.py --copy --transition none`
- Re-encoding: none (limited to clips with the same codec and the same parameters)
- Difficulty: **Medium to high**. Integration of the sample tables of multiple files, making the timestamps continuous, and detection and rejection of parameter mismatches are required
- Clues to demand: #681 (a decision record on the matter of the total duration becoming shorter due to the default crossfade — the developer's own design ticket). External reports are thin

### 5th (on hold): Frame extraction (thumbnails / tile images)

- Corresponding existing operations: the sheet generation of `look.py`, the extraction side of `sequence.py`, and the material acquisition of `freeze.py`
- Difficulty: **High**. Decoding of H.264 and the like is essential, and it directly touches the design policy of "not holding codec implementations in-house". Because a decision must come first on whether to adopt delegation to OS decoders (VideoToolbox / Media Foundation, etc.), it is excluded from the initial scope of Stage 2

## 4. Clues to Demand (Issues) — An Honest Note

- **Per-tool usage data (what was used how many times) does not exist.** In the repository's Issue #689, "local, opt-in usage recording" was discussed as a Decision, but no aggregated values have been published. Therefore, the ranking in this inventory is based primarily not on usage results but on "difficulty and the degree of reuse of the foundation", and the Issues were used only as supplementary clues.
- The total number of Issues reaches #861, but most are the developer's own (kajisho5's) QA and design tickets. **There are 41 filed by external users** (the total_count of the GitHub search `repo:kajisho5/ffmpeg-skill -author:kajisho5`, obtained on 2026-12-05).
- Tendencies among the external 41:
  - **The subtitle (caption) family is the most numerous** (#861 performance of the placement check, #848, #765 missing cues for full-width numerals, #623 direction for right-to-left languages, #436, #396, #395, #393, #276). However, subtitles are Stage 4 and are outside the initial scope of this plan
  - **The cut family is next** (#397, #336, #316, #611). All are failures of the kind that verification can prevent: "silently dropping / shifting / stopping"
  - There are also many environment / doctor-related items (differences in ffmpeg builds on Windows/macOS, fonts, the stdin problem of the #664 MCP, #234 locale decoding, #111 input deletion when ffprobe fails, and so on), but these are problems of the skill layer and do not connect directly to the priorities on the engine side
  - As feature requests, there are items in the direction of "delegation to the hardware foundation", such as #694 (NVENC support, with a patch), #314 (automatic use of VideoToolbox), and #328 (the default value of the ASR model), and their direction matches the Stage 4 policy of the overall design
- n=41 is small, and it is no more than a proxy for frequency of use. This is limited to reading the tendency that "external pain is concentrated in subtitles and in the accuracy of cutting".

## 5. Summary

- The order for the entry into Stage 2, **remux (establishing the mux writer) → cut (the core)**, matches both the overall design's policy of "from the foundation" and the distribution of the external failure reports
- Audio extraction is a small addition after remux is complete, and join comes after that. Frame extraction is on hold until the decision on decoder delegation
- As long as there is no usage data, this ranking is a ranking of "ease of building and degree of reuse", not a ranking of demand. If aggregation of the opt-in usage recording (#689) becomes available in the future, the premise is that the ranking will be reviewed
