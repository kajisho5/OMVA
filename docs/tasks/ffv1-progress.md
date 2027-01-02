# ffv1 progress

## Stage 1 — RFC 9043

Implemented range symbols and state transitions, Rice runs and adaptation, context quantization, prediction, reversible colour conversion, inline parameters, configuration records, slicing, error detection and frame history. The reader handles versions 0, 1 and 3, including custom transitions. Version 3.4 encoding offers Rice at 8 bits and range coding at up to 16 bits. Use ffv1_encode RAW OUTDIR WIDTH HEIGHT FORMAT DEPTH range|rice and ffv1_decode WIDTH HEIGHT CONFIG RAW PACKET [PACKET ...]. Planes are Y, optional Cb and Cr, or R,G,B with alpha last. Depths above 8 use little-endian words.

No official corpus identified in the RFC. Initial testing with pinned ffmpeg 9.1 found an RGB Rice discrepancy on BGR0 and BGRA. The interleaved RGB traversal in section 4.7 needs one shared run index, unlike the separate YCbCr plane traversals. Added a regression test. All 19 standalone tests passed. All 42 four-frame streams then matched exactly, including 36 Rust streams decoded by both implementations using generated AVI test wrappers. A separate sweep of 120 streams, including odd sizes and context models 0 and 1, also matched.

## Stage 2 — Independent slice processing

The ordered worker pool keeps the serial path for small grids. After parallelization the 42 generated streams still matched. All 19 focused tests passed.

One testsrc2 keyframe, planar 4:2:0, FFV1 v3 default range table. Median CLI wall time in milliseconds over three trials after one warm-up, including startup and file I/O. FFmpeg n9.1 uses -level 3 -coder -2 -g 1 -slices 4 -slicecrc 1 with AVI input/output. OMVA uses rustc -O -C overflow-checks=yes and raw packets plus a separate configuration record. Both decoders read identical FFmpeg-produced packets. Thread limits apply to the codec. Packet sizes exclude containers and configuration records.

| Source | Task | Serial ms | Parallel ms | Reduction | FFmpeg default ms | FFmpeg single ms | OMVA bytes | FFmpeg bytes |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| 1080-8 | encode | 52.1 | 33.3 | 36.1% | 77.8 | 80.0 | 110630 | 112204 |
| 1080-8 | decode | 82.9 | 42.8 | 48.4% | 57.7 | 62.1 | — | — |
| 1080-10 | encode | 62.9 | 32.4 | 48.4% | 73.8 | 233.1 | 142909 | 146059 |
| 1080-10 | decode | 87.9 | 48.3 | 45.0% | 65.1 | 67.2 | — | — |
| 2160-8 | encode | 216.7 | 129.2 | 40.4% | 386.3 | 287.2 | 425086 | 417120 |
| 2160-8 | decode | 403.1 | 275.6 | 31.6% | 169.0 | 205.5 | — | — |
| 2160-10 | encode | 256.7 | 127.2 | 50.5% | 224.5 | 739.4 | 547945 | 548199 |
| 2160-10 | decode | 402.1 | 266.3 | 33.8% | 181.5 | 248.1 | — | — |

Every OMVA configuration and packet was identical before and after the change. Every decoded output matched the source SHA-256, including independent OMVA encode/decode round trips.

The machine was shared with builds and tests, and individual trial times varied substantially. Treat these as local observations. The OMVA encoder used its aligned grid (4 slices for 1080p and 16 for 2160p). FFmpeg also decoded all four OMVA range packets and both 8-bit Rice packets to exact raw input. Serial and parallel decoders gave the same errors on 50 multi-slice corruptions. Restricting execution to one CPU reproduced the 1080p 8-bit packet and samples.

### FFV1 robustness

Two Rust runs with overflow checks and a 600,000 KiB process address-space limit used the same fixed seeds. The decoder processed 28,000 changed inputs per run. Seeds included 12 synthetic round trips, six independently generated FFmpeg v0/v1 packets and 13 v3.4 configuration and packet pairs including two-pass and custom transition records. Each group below has 4,000 trials.

|Change|Frames returned|
|---|---:|
|Inline packets|566|
|Version 3 packets|0|
|Slice contents with repaired length and CRC|39|
|Configuration records|1|
|Configuration records with recomputed CRC|378|
|Duplicate, remove, reorder slices or alter footers|0|
|Dimension changes including zero, 65535, 65536 and usize::MAX|78|

Edits included bit flips, fills, deletions, truncation, duplication, byte swaps, reversal, overwrite and insertion. All 1,062 decoded results passed format, plane length and sample bounds checks. The other 26,938 attempts returned errors. Accepted damaged streams have no independent pixel oracle. Another 6,000 encoder cases per run changed plane counts, samples, precision, sampling shifts and dimensions. All 2,033 successful encodes decoded to the input samples, with 3,967 errors. Neither run panicked or exceeded ten seconds per case. Maximum measured decode and encode times were 89.21 ms and 3.16 ms respectively. Peak child RSS was 44,532 KiB. The accepted output logs matched byte for byte across both runs.

## Stage 3 — Repository checks

On Linux, cargo test passed 718 tests. Both example test targets and cargo clippy (default and both examples) passed. python3 .claude/skills/verify/check.py ffv1 passed with the pinned FFmpeg 9.1 build in 8.9 s for the comparison script.

## Next

Review the draft and the documented coverage limits.
