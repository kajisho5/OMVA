# gif progress

## Stage 1 — GIF87a and GIF89a

From the GIF89a specification hosted by W3C, including Appendices E and F. Read interlaced and sequential images, global and local palettes, transparent indices, disposal, loop counts and delays. Write LZW with growing codes and table resets, reduce large palettes by weighted median cuts, and crop unchanged opaque pixels. The reader handles deferred clear codes. The examples use full RGBA frames.

The generated script passed 70 FFmpeg 9.1 comparisons, half from each writer. It exposed a single zero byte after a byte-aligned end code on some FFmpeg streams. A regression test now checks the alignment and rejects longer or nonzero tails. Independent round trips included an opaque 256-color frame followed by transparency. The focused standalone suite passed.

## Stage 2 — Performance and robustness

Cache exact palette lookups, replace general dictionary operations with bounded LZW tables and reuse retained canvases. In 500 additional streams and their damaged variants the LZW outputs and errors stayed identical. An initial run had 1080p decode wall time rise from 24.3 to 33.8 ms even as CPU time fell from 20.8 to 12.0 ms. The repeat below had lower medians in both measures. These are local timings under contention.

One opaque 8-bit RGBA testsrc2 frame, losslessly represented on a fixed 3:3:2 RGB grid. Median wall time of three CLI trials after one warm-up, including startup and file I/O. FFmpeg n9.1 uses GIF with palettegen=reserve_transparent=0 and paletteuse=dither=none, with codec thread settings at default and -threads 1. OMVA uses rustc -O -C overflow-checks=yes. Decoding uses the same FFmpeg-created still in every case.

| Frame | Task | Before ms | After ms | Reduction | FFmpeg ms | FFmpeg 1 thread ms | OMVA bytes | FFmpeg bytes |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| 1080p | encode | 289.3 | 96.5 | 66.7% | 252.1 | 258.0 | 64484 | 67781 |
| 1080p | decode | 78.0 | 33.4 | 57.2% | 136.0 | 176.5 | — | — |
| 2160p | encode | 1087.0 | 393.5 | 63.8% | 999.9 | 919.6 | 227102 | 235645 |
| 2160p | decode | 262.0 | 208.0 | 20.6% | 575.9 | 752.4 | — | — |

Before and after files were identical. Every decoded RGBA frame matched the source SHA-256, including FFmpeg decoding both OMVA outputs. Timings are local measurements on a shared machine.

Median process CPU time in milliseconds, user plus system across all threads.

| Frame | Task | Before CPU | After CPU | Reduction | FFmpeg CPU | FFmpeg 1 thread CPU |
|---|---|---:|---:|---:|---:|---:|
| 1080p | encode | 114.6 | 38.7 | 66.2% | 81.6 | 83.0 |
| 1080p | decode | 31.2 | 13.7 | 56.2% | 48.1 | 46.9 |
| 2160p | encode | 440.6 | 156.1 | 64.6% | 388.5 | 445.3 |
| 2160p | decode | 100.0 | 93.9 | 6.0% | 217.8 | 286.4 |

### GIF robustness

The 52 valid seeds included 24 independently generated FFmpeg GIFs, 16 hand-built animations and 12 local exact round trips. Six FFmpeg files initially failed with a single zero byte after a byte-aligned LZW end code. After accommodating this case, all 24 matched FFmpeg RGBA byte for byte. Tests also reject unaligned padding, nonzero or multiple extra bytes. The hand-built examples use literal codes with frequent Clears, local and global palettes, alternate interlace orders, transparency, all four defined disposal values, comments, loop metadata and different sub-block lengths.

Two fixed-seed optimized Rust runs with overflow checks and a 600,000 KiB process address-space limit each exercised 32,000 altered streams in eight groups of 4,000. Mutations included bit changes, fills, deletion, truncation, duplication, reversal, exchange, overwrite, insertion and excessive dimensions. All altered streams differed from their originals.

|Target|Decoded images|
|---|---:|
|Whole file|862|
|Signature or logical screen|1074|
|Global or local color table|3696|
|Graphic control|2103|
|Image descriptor|538|
|LZW data with updated sub-block length|479|
|Application extension|2613|
|Framing, sub-block lengths and trailer|0|

The 11,365 accepted streams produced full RGBA canvases with binary alpha and zero RGB under transparency. The other 20,635 returned errors. Pixels after arbitrary corruption have no independent oracle. Another 4,800 encoder trials modified dimensions, frame counts, sample lengths, alpha, timing, frame order, repeated frames and loops. All 2,400 accepted cases had exact round trips including metadata. The other 2,400 returned errors.

No panic or ten-second timeout occurred. Maximum measured decoder and encoder calls took 30.64 ms and 33.23 ms respectively. Peak RSS was 10,624 KiB. The 60,744,168 bytes of accepted-output logs matched exactly across both runs and an earlier snapshot.

## Stage 3 — Repository checks

On Linux, cargo test passed 712 tests. The example test targets and cargo clippy (default and examples) passed. python3 .claude/skills/verify/check.py gif passed with the pinned FFmpeg 9.1 build in 10.8 s for the comparison script.

## Next

Review the draft and the documented coverage limits.
