# h263 progress

## Stage 1 — ITU-T H.263 (01/2005)

Implement picture and GOB syntax, the five standard geometries, basic extended PTYPE with custom size and clock, macroblock and coefficient VLCs, dequantization, inverse DCT, motion vector prediction and half-sample compensation. The example writes YUV420p. Unsupported optional tools fail explicitly.

The generated script passed 15 FFmpeg 9.1 comparisons and rejected a truncated picture. A separate 40 clips across standard formats showed 96,706 differing bytes out of 71,495,424, peak 2. Nine constructed GOB and end-marker examples matched expected samples. An Annex A check with 60,000 blocks had peak error 1, worst per-pixel MSE 0.0002 and overall MSE 0.0000140625.

## Stage 2 — Performance and robustness

Specialize inverse transforms, single-bit fields and copying of unchanged blocks. Add validation for GOB frame IDs, extended pixel aspect and I-picture rounding. The focused tests include exhaustive VLC prefix traversal.

### H.263 baseline decode speed

Each 48-frame clip uses FFmpeg 9.1 `testsrc2` at 30000/1001 Hz encoded with `-pix_fmt yuv420p -c:v h263 -g 12 -q:v 5 -f h263`. Measurements are median wall times in milliseconds for three fresh CLI runs after one warm-up, including file I/O and raw yuv420p output. Rust used `rustc --edition=2021 -O -C overflow-checks=yes`. FFmpeg 9.1 used `-c:v h263 -f h263` with default threads and with `-threads 1` before the input. Shared-host timings vary.

| Size | Input bytes | YUV bytes | Rust before | Rust after | FFmpeg default | FFmpeg 1 | Speedup | Peak difference | PSNR (dB) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 704x576 | 704585 | 29196288 | 143.7 | 103.5 | 45.0 | 41.4 | 1.39× | 2 | 71.42 |
| 1408x1152 | 2327636 | 116785152 | 629.3 | 315.2 | 159.8 | 147.9 | 2.00× | 2 | 75.69 |

Rust YUV SHA-256 digests were identical before and after optimization in all runs. Both FFmpeg thread settings yielded identical bytes to each other. Peak error and PSNR compare Rust with FFmpeg across all samples of all planes.

- 704x576 `4f87e075ef7311a9942b6f001d0e89f594374bfcd0a96fdeb7d02aad6d602314`
- 1408x1152 `d6a96242aa0889097c16c7bbc5b3fbed0a10d20ff226492397505f37974589bb`

### H.263 robustness and pixel comparisons

All 64 clips decoded to 163 pictures of the expected dimensions and plane sizes. The 40 FFmpeg baseline files included single I pictures and I/P sequences at all five standard source sizes, quantizers 3–31 and optional GOB headers. Another 15 FFmpeg H.263+ clips covered custom sizes from 20×20 to 636×356 at 24 fps. The decoder differed from FFmpeg on 96,706 of 71,495,424 standard-size YUV samples and 12,813 of 3,509,352 custom-size samples. Neither group exceeded two sample units of absolute error. Nine hand-built sub-QCIF I/P streams with absent, unaligned or byte-aligned GOB headers and EOS codes matched their independently calculated DC-only and skipped-picture samples exactly in both decoders.

Checks exposed acceptance of inconsistent GOB frame identifiers, nonzero intra rounding flags, forbidden or reserved pixel aspect ratios and invalid extended ratios. The final build rejects all targeted malformed examples and preserves the exact pixels of valid reduced extended ratios.

Two optimized Rust runs with overflow checks and a 600,000 KiB address-space limit processed 24,000 changed streams each. Every group contained 3,000 changes. Cases favored small pictures and periodically included larger inputs. Edits included insertion, deletion, truncation, fills, duplication, overwrite, bit changes, exchange and reversal.

|Target|Successful results|
|---|---:|
|Whole first picture|344|
|Start code, reference, type, dimensions or quantizer|831|
|Unsupported tool flags or incomplete extended headers|0|
|First macroblocks|1764|
|Body bits and byte runs|1309|
|Later-picture suffixes|157|
|Frame removal, repetition or replacement|1688|
|Changed header or payload of a later picture|595|

Each run produced 6,688 nonempty results with valid dimensions and plane lengths and 17,312 errors. Damaged streams have no independent sample oracle. Peak RSS was 15,320 KiB and maximum measured call time was 47.08 ms. No panic or ten-second timeout occurred. The 279,324,263-byte accepted output logs had identical SHA-256 digests.

## Stage 3 — Repository checks

On Linux, cargo test passed 711 tests. The example test targets and cargo clippy (default and examples) passed. python3 .claude/skills/verify/check.py h263 passed with the pinned FFmpeg 9.1 build in 14.6 s for the comparison script.

## Next

Review the draft and the documented coverage limits.
