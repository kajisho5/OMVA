# webp progress

## Stage 1 — RFC 9649

Read RIFF, VP8X, ANIM, ANMF, ALPH, VP8 and VP8L. Reuse the existing VP8 public decoder, recover filtered alpha, decode the lossless transform chain, entropy groups, prefix codes, color cache and overlapping copies. Compose straight RGBA frames using linear sRGB (CSS Color 4), clip disposal to the last rectangle and retain loop counts and durations. Write VP8L with palette packing, green subtraction, prediction, LZ77 and canonical codes. Examples read and write consecutive RGBA canvases.

In an optimized standalone build with overflow checks, 13 focused tests passed. The generated comparison with FFmpeg 9.1 passed 81 still and four animated streams, including dual decoding of writer outputs. Additional standalone checks passed on 84 FFmpeg lossless payloads and 105 writer cases including hidden RGB.

## Stage 2 — Performance and robustness

Sample color decorrelation without a full temporary image, separate prediction borders and expand periodic references by copying already reconstructed repetitions. All 1,800 generated encoder comparisons retained identical bytes. The writer produced 1.98–2.03 times the size of libwebp on these two lossless frames. It uses one entropy group and a limited predictor search without a color cache.

One opaque 8-bit RGBA testsrc2 frame, VP8L lossless. Median wall time of three CLI trials after one warm-up, including startup and file I/O. FFmpeg n9.1 uses libwebp -lossless 1 (default quality), with codec thread settings at default and -threads 1. OMVA uses rustc -O -C overflow-checks=yes. Decoding uses the same FFmpeg-created still in every case.

| Frame | Task | Before ms | After ms | Reduction | FFmpeg ms | FFmpeg 1 thread ms | OMVA bytes | FFmpeg bytes |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| 1080p | encode | 39.4 | 26.9 | 31.8% | 123.6 | 164.2 | 196886 | 99202 |
| 1080p | decode | 19.8 | 18.3 | 7.1% | 52.2 | 50.3 | — | — |
| 2160p | encode | 348.7 | 119.9 | 65.6% | 362.8 | 385.3 | 782866 | 385350 |
| 2160p | decode | 72.2 | 59.1 | 18.1% | 176.3 | 180.7 | — | — |

Before and after files were identical. Every decoded RGBA frame matched the source SHA-256, including FFmpeg decoding both OMVA outputs. Timings are local measurements on a shared machine.

Median process CPU time in milliseconds, user plus system across all threads.

| Frame | Task | Before CPU | After CPU | Reduction | FFmpeg CPU | FFmpeg 1 thread CPU |
|---|---|---:|---:|---:|---:|---:|
| 1080p | encode | 38.2 | 26.6 | 30.4% | 121.6 | 159.1 |
| 1080p | decode | 19.4 | 18.0 | 7.0% | 54.6 | 49.0 |
| 2160p | encode | 346.8 | 119.6 | 65.5% | 365.7 | 375.2 |
| 2160p | decode | 70.6 | 58.7 | 16.9% | 175.9 | 182.7 |

### WebP robustness and seeded faults

The VP8L decoder reproduced the original pixels of all 84 independent lossless files encoded with FFmpeg and libwebp from synthetic BGRA samples. Inputs ranged from 1×1 to 701×131 with single rows and columns, 1 to 257 available colors, gradients, correlated channels, seeded noise and nonzero alpha. Separate lossless round trips covered hidden RGB under zero alpha.

Two optimized Rust runs with overflow checks used a 600,000 KiB process address-space cap. The 77 valid seeds comprised 32 FFmpeg stills and animations with varied compression and alpha, 36 more independent lossless stills and nine locally encoded examples. All seeds decoded before mutation. Each run processed 32,000 modified inputs, 4,000 per group. Where appropriate, edits preserved chunk nesting and updated length and padding. Mutations included bit flips, fills, deletion, truncation, duplication, byte exchange, reversal, overwrite, insertion and excessive dimension claims.

|Target|Images returned|
|---|---:|
|Entire RIFF file|408|
|VP8L payload|487|
|VP8 payload|2377|
|ALPH payload|972|
|ANMF frame header|757|
|VP8X canvas and flags|1796|
|ANIM background or loop metadata|4000|
|VP8L dimensions, signature and flags|329|

All 11,126 accepted decodes returned nonempty images with complete RGBA canvases. The remaining 20,874 returned errors. The changed streams have no independent pixel oracle. An additional 4,000 encoder trials varied dimensions, frame counts, RGBA lengths and content, and durations. All 1,600 accepted encodes round-tripped to identical pixels and frame timing. The other 2,400 returned errors.

Neither run panicked or reached ten seconds per input. Maximum per-call times were 184.25 ms for decoding and 9.59 ms for encoding. Peak RSS was 247,272 KiB. An earlier diagnostic run traced the largest allocation to a valid 983,041×16 animation with three complete canvases within the aggregate pixel limit. Giant out-of-bounds dimensions were rejected. Accepted outputs, including metadata and encoder bytes, matched exactly across both runs and the earlier unoptimized codec snapshot.

## Stage 3 — Repository checks

On Linux, cargo test passed 688 tests. The example test targets and cargo clippy (default and examples) passed. python3 .claude/skills/verify/check.py webp passed with the pinned FFmpeg 9.1 build in 16.9 s for the comparison script.

## Next

Review the draft and the documented coverage limits.
