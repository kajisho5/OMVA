# AV1 encoder progress

## Stage 1 — temporal units and adaptive symbols

The Rust encoder emits a temporal delimiter, sequence header and shown lossless key frame. It codes square partitions including forced edge splits, skip, DC modes and adaptive range symbols. The example writes IVF at 24 fps. Source: [AV1 Bitstream & Decoding Process Specification](https://github.com/AOMediaCodec/av1-spec/tree/5e04f3f75e73a5898d7616c47c52f032144b8f80), syntax, semantics, parsing, additional tables and Annex A. Initial distributions were extracted by script from the normative tables.

Three standalone Rust tests passed. Both OMVA and ffmpeg 9.1 decoded all 22 neutral 8-bit 4:2:0 pictures exactly at 11 sizes from 1x1 to 3840x2160 including 63x75. That case exposed a second carry into a pending byte, now covered by the carry test. This stage rejects non-neutral samples.

## Stage 2 — lossless 4:2:0 pictures

Reverse the lifting steps of the normative 4x4 inverse Walsh-Hadamard transform, predict DC from each available set of four edge samples, then code the last position, reverse-scan levels, signs and Golomb tails. Use the lossless default tables and separate level and sign histories for each plane. Replicate the last row and column up to the coded grid.

Four Rust tests passed. A scratch script encoded four pictures per geometry (zero, maximum, seeded random bytes, ramp) at 1x1, 3x5, 8x8, 16x16, 32x24, 63x75, 75x63, 67x67, 127x128, 211x345 and 512x256. OMVA and ffmpeg 9.1 both reproduced every byte of all 44 pictures.

## Stage 3 — profiles and sample formats

The library and example now take depth (8, 10, 12) and sampling (0 monochrome, 1 4:2:0, 2 4:2:2, 3 4:4:4). Samples wider than a byte are little-endian and checked before coding. The sequence selects Main, High or Professional as needed. The example takes WIDTH HEIGHT DEPTH SAMPLING in.yuv out.ivf and creates a new file.

Six Rust unit tests passed. The integration test logic against standalone binaries matched all 216 pictures in both OMVA and ffmpeg 9.1 (36 streams, six patterns, all 12 combinations, 1x1, 63x75 and 135x67). The scratch run also matched 192 pictures including 7x9.

## Stage 4 — hostile input and fault detection

A deterministic standalone harness with overflow checks mutated 20,000 inputs (bit flips, truncation, duplication, swaps, missing samples, extreme widths, heights, depths and sampling codes). 3,058 encoded, 16,942 returned errors, no panics or ten-second timeouts. Maximum encode time was 37.72 ms, peak child RSS 8,320 KiB. These were small real buffers with dimensions up to 67 before corruption.

All 24 temporary faults in scratch copies were detected. Two escaped the initial signals, so small_neighbors now checks the context for neighbors at level three and eob_context_boundaries checks the last-position context changes. Both failed on replanting. Eight unit tests passed on the original.

## Stage 5 — speed

Flat transforms use their exact DC coefficient. A bounded batch of at most four pictures runs in scoped threads and returns units in display order. Nine unit tests passed including serial versus parallel equality. All 216 generated pictures still matched both decoders. Both clippy checks passed.

Times in seconds including file I/O, medians of three interleaved runs per configuration on a shared four-core host. Four lossless 4:2:0 testsrc2 pictures per case at 24 fps. Each retained variant produced identical IVF bytes to the serial baseline and decoded back to the input through both OMVA and ffmpeg 9.1.

|Case|Baseline|Flat DC|Flat DC + batches|Bytes|
|---|---:|---:|---:|---:|
|1080p 8|0.4695|0.2393|0.2002|549409|
|1080p 10|0.5420|0.3348|0.3517|828358|
|2160p 8|1.6060|0.8438|0.4957|1987929|
|2160p 10|1.6079|1.5818|0.7464|3022564|

Summed medians fell from 4.2254 to 2.9997 to 1.7940 seconds (29.0% and 40.2% reductions). Batching slightly regressed 1080p 10-bit. Measurements have scheduling noise. An initial run shared a temporary output path with another benchmark and was discarded. These runs use distinct paths.

## Matched quality and final checks

The same four inputs were encoded with ffmpeg 9.1 libaom-av1 -g 1 -aom-params lossless=1 -crf 0 -b:v 0. All eight libaom outputs decoded byte-for-byte to the source with ffmpeg. As above, each OMVA result was verified against the source with both decoders. Median of three wall times, seconds. Same shared machine, separate runs under varying load.

|4 pictures|OMVA s / bytes|ffmpeg -threads 1 s / bytes|ffmpeg default threads s / bytes|OMVA size vs default|
|---|---:|---:|---:|---:|
|1080p 8|0.2002 / 549409|28.0702 / 409153|16.3177 / 408738|+34.4%|
|1080p 10|0.3517 / 828358|42.3930 / 631038|24.1555 / 630899|+31.3%|
|2160p 8|0.4957 / 1987929|166.5031 / 1541315|100.9177 / 1540330|+29.1%|
|2160p 10|0.7464 / 3022564|211.1678 / 2429889|84.7873 / 2428022|+24.5%|

1.7940 s summed versus 448.1341 / 226.1782 s. OMVA has a much narrower search and loses on bytes in every case. A preliminary libaom run using CRF 0 and zero target bitrate without the explicit lossless and intra options failed the fidelity check for single-thread 2160p 10-bit at byte 44,132,497. OMVA, dav1d and libaom decoding agreed with each other there. That result is excluded from the equal-quality comparison.

cargo test passed 645 tests. cargo test --example av1_encode built the example (no local tests). Both clippy checks were clean. python3 .claude/skills/verify/check.py av1_encoder passed (55.2 s). A post-batching repeat of 20,000 mutations produced 3,064 encodes and 16,936 errors, max 72.32 ms, 8,320 KiB peak, no panic or timeout.

## Lossy extension 1 — transforms and intra pictures

From the AV1 specification in stage 1, added 4-, 8- and 16-point square DCT_DCT, inverse butterflies, quantization and reduced-set coefficient coding across all four CDF groups. The encoder accepts qindex 1–255 for 8- or 10-bit 4:2:0. Compare 16×16 and four 8×8 partitions using reconstructed squared error and an estimated rate for syntax and levels. Test DC, vertical and horizontal luma predictors with DC chroma.

17 standalone tests passed. A separate evaluation of the inverse stages matched 1,530 probes across qindex, size and depth. Scratch dumps of reconstructed samples matched OMVA and ffmpeg 9.1 byte for byte on 56 testsrc key frames (8×8 through 320×180, including 127×75, four quantizers and both depths), plus 40 testsrc2 cases at even sizes. A 127×75 testsrc2 generator request yielded 126×74 samples, so the odd-size test uses RGB testsrc converted to 4:2:0 instead.

## Lossy extension 2 — inter pictures and loop filtering

Use two past anchors and reordered pairs with a hidden future anchor, a bidirectionally predicted picture and show_existing_frame. Compare single-reference NEWMV and zero motion, the average of LAST and BWDREF at zero motion, and intra candidates. Implemented the §7.10.2 spatial stack, quarter-pixel search, regular interpolation and the luma loop filter with equal directional strengths. Reconstructed reference padding replicates the visible edges.

29 standalone tests passed. Direct checks included 3,000 mixed motion grids and 18,432 interpolation comparisons. A scratch reconstruction dump matched OMVA and ffmpeg 9.1 byte for byte on each plane of 56 six-picture testsrc streams and 56 eight-picture testsrc2 streams (784 pictures), including 8- and 10-bit 4:2:0, qindex 1, 70, 140 and 230, odd dimensions and partial superblocks. The filtered single-picture test also passed all 56 testsrc cases.

## Lossy extension 3 — quality and average rate

The example accepts an optional `--qp 1..255` or `--bitrate BPS FPS` for 8/10-bit 4:2:0. The latter updates the index from the bit cost and bounded accumulated debt of each displayed picture or pair, excluding IVF overhead. The old invocation remains lossless. Short sequences or unattainable budgets can miss their target. This is not a buffer model.

31 module tests passed. On 260 frames of 130×98 testsrc2 at 25 fps, 70/140 kbit/s targets gave 70.932/140.886 at 8 bits and 70.759/140.803 at 10 bits. All 1,040 pictures agreed between OMVA and ffmpeg 9.1, including the key-frame restart. Added dual decoding at two fixed indices and one target to run_tests.py.

## Lossy extension 4 — validation and speed

Specialize interpolation by row width, avoid the identity pass, use bounded intermediates, test exact LAST matches before transforms and stop decisions at proven cost bounds. All four large streams agreed between decoders and were byte-identical before and after. The 784-picture reconstruction comparison also passed again.

Three testsrc2 pictures, qindex 130, median of three wall times in seconds. The paired Rust measurements alternate builds on one CPU. CPU time in parentheses. Separate ffmpeg 9.1 libsvtav1 runs used defaults and -threads 1 with lp=1. Different quality settings, not a matched comparison.

|Size and depth|Before|After|ffmpeg default|ffmpeg single|
|---|---:|---:|---:|---:|
|1080p 8|1.3545 (0.9354)|1.1908 (0.6685)|0.3965|0.4201|
|1080p 10|1.7049 (0.9851)|1.1677 (0.6646)|0.4940|0.7355|
|2160p 8|5.7759 (3.5475)|4.1018 (2.4914)|0.9391|1.3448|
|2160p 10|5.0566 (3.6278)|3.7526 (2.8083)|1.2518|1.8747|

Sum of paired medians fell 26.5% wall and 27.1% CPU. Shared machine load affected timing. In the initial unpaired measurements wall times went from 1.1810/1.1618/4.2401/3.8550 to 0.7056/0.8064/3.0428/5.2398 including a regression at 2160p 10-bit during concurrent compilation.

## AV1 lossy hostile inputs and fault injection

Standalone Rust 2021 scratch builds used overflow checks. The hostile driver used optimization level 3, a fixed seed of `0x18913571db` and 20,000 cases. Each case attempted to construct a fresh lossy encoder and encode a batch from three 4:2:0 pictures. The source buffers used dimensions from 1 to 65 before mutation. Changes included byte flips, sample swaps, insertions, duplication, deletions, truncation, missing chroma, empty input, out-of-range 10-bit values, and invalid or extreme widths, heights, depths, quantizers, bitrates and frame rates. One set paired a 4096×2304 claim with a small buffer. The driver checked each expected success or rejection, output count and nonempty temporal units, or error code and message.

- 4,000 encoded (1,998 QP, 2,002 bitrate), 16,000 rejected. The maximum was 47.528701 ms in case 6,760. Timing covers encoder construction and the attempted batch, excluding test data generation. The per-case threshold was 10 s.
- Child peak RSS 8,448 KiB (Linux RUSAGE_CHILDREN). No panic, timeout or unexpected result.
- In a separate run the first 100 accepted cases (52 at 8 bits and 48 at 10 bits, 49 QP and 51 bitrate) were decoded with OMVA and ffmpeg 9.1. All 300 pictures matched the encoder's reconstructed visible samples in display order in both decoders. For the remaining 3,900 accepted batches the driver checked the output count and nonempty temporal units.

- This used the optimized working tree, including updates to `lossy.rs` and `motion.rs` on top of `8ca668c`. All 4,000 accepted batches (12,000 temporal units, including lengths) were byte-identical before and after optimizing motion interpolation and lossy mode selection.

An initial harness assertion used the HEVC minimum of one bit per picture. AV1 supports fractional budgets, so the final harness rejects only zero bitrate when fps is valid. It tests positive rates as low as one bit per second at 1,000 fps.

The unmodified encoder passed all 31 standalone tests. The tests detected 34 of 34 planted faults. Each fault was compiled separately from a clean copy.

## AV1 matched quality

10 clips at 256×144, 16 frames each. SVT-AV1 defaults were CRF 35 and preset 8. Both decoders agreed on every sample in 124 Rust and 10 reference streams.
The optimized build reproduced all 34 matched endpoints byte for byte on 3 runs each.

| Metric | SVT bytes | Rust bytes | Size ratio | SVT s | Baseline s | Optimized s | Time ratio |
|---|---:|---:|---:|---:|---:|---:|---:|
| PSNR | 141,970 | 276,655 | 1.95× | 1.7691 | 14.3666 | 7.4592 | 4.22× |
| SSIM | 141,970 | 305,229 | 2.15× | 1.7691 | 12.9879 | 7.7558 | 4.38× |

| Clip | PSNR qindex | Size | Time | SSIM qindex | Size | Time |
|---|---:|---:|---:|---:|---:|---:|
| motion-8 | 61–62 | 1.99× | 4.49× | 49–50 | 2.30× | 4.39× |
| quiet-8 | 24–25 | 1.99× | 4.05× | 24–25 | 1.99× | 4.03× |
| grain-8 | 90–91 | 2.01× | 5.99× | 90–91 | 2.16× | 5.91× |
| cuts-8 | 86–87 | 1.64× | 5.74× | 82–83 | 1.72× | 5.63× |
| screen-8 | 42–43 | 1.89× | 3.05× | 22–23 | 2.33× | 3.05× |
| motion-10 | 66–67 | 1.98× | 3.70× | 54–55 | 2.29× | 3.86× |
| quiet-10 | 33–34 | 1.76× | 4.96× | 32–33 | 1.85× | 5.39× |
| grain-10 | 92–93 | 2.04× | 7.10× | 91–92 | 2.22× | 6.93× |
| cuts-10 | 87–88 | 1.65× | 4.17× | 83–84 | 1.75× | 6.14× |
| screen-10 | 47–48 | 1.87× | 1.70× | 29–30 | 2.32× | 1.49× |

Ratios divide Rust by SVT. Estimates interpolate between adjacent qindices separately for PSNR average and SSIM All. Timings include startup and I/O on a shared machine. SVT and optimized settings use medians of 3 runs. Baseline times use one run per setting. Timing comparisons are approximate because the load varied during compilation and concurrent encoder runs.

None of the ten clips reached 1.3× under either metric. Motion has a short search range and the bidirectional candidate cannot translate. Static areas repeatedly signal small blocks, and hard cuts do not trigger an early key frame. Grain challenges the scalar quantizer and our estimated coefficient costs. Text has only three intra predictors and no palette. The encoder tries several reconstructions serially. These are likely contributors, not isolated causal measurements.

cargo test passed 667 tests, cargo test --example av1_encode completed with no separate tests. cargo clippy and cargo clippy --example av1_encode were clean. python3 .claude/skills/verify/check.py av1_encoder passed in 14.4 s, including the 216 lossless and 48 quantized picture comparisons.

## Next

Keep this draft open. The measured compression gap and tool limitations remain.
