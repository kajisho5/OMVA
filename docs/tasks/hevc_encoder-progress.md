# HEVC encoder

## Stage 1 — Annex B, parameter sets and PCM

- Branch from codex/hevc-decoder-speed at 076e496. The encoder is a separate Rust module. Source: [H.265 (01/2026)](https://www.itu.int/rec/T-REC-H.265-202601-I/en), §§7.3–4, 9.2, 9.3, Annexes A and B. Extracted Tables 9-52 and 9-53 from the recommendation. Arithmetic coding follows Figures 9-10 through 9-15.
- Added a checked planar input format, RBSP and emulation prevention, VPS, SPS, PPS, IDR slice, arithmetic decisions and PCM. Main 4:4:4 16 Intra profile, one picture per access unit. PCM establishes an uncompressed fallback. No compression claim at this stage.
- Six standalone unit tests passed. A scratch driver wrote deterministic 130×98 random planes with 4:0:0, 4:2:0, 4:2:2 and 4:4:4 sampling. The OMVA HEVC decoder matched all original bytes at 8, 9, 10, 12, 14 and 16 bits. ffmpeg 9.1 matched all 16 cases at 8, 9, 10 and 12 bits. It explicitly rejects the 14- and 16-bit depths in the SPS, so there is no independent confirmation for those eight cases.

## Stage 2 — lossless intra prediction and residual coding

- Added horizontal and vertical intra prediction with implicit residual DPCM, chroma including split 4:2:2 transforms, transform and quantization bypass, diagonal coefficient groups, adaptive Rice remainders, bypass bins, context rollback for PCM and post-encapsulation stuffing (§§7.3.8, 8.4, 9.3). Added the raw input example and a generated test script.
- Fixed an initial significance-context error. Table 9-4 assigns the shared intra contexts to entries 126 and 127 of Table 9-29. A new regression checks that pair. The 21 monochrome probes with noise, ramps, sparse changes, midpoint and other flat signals now match the original samples in both decoders. Repeated the Stage 1 random-plane comparisons with the same results.
- 12 standalone unit tests passed. cargo clippy --lib --example hevc_encode was clean. Running tests/hevc_encoder/run_tests.py with a standalone build of the example and the existing OMVA hevc_decode binary verified all 18 generated cases (54 pictures), including non-aligned sizes. Both decoders matched the raw inputs byte for byte. The five-picture 320×240 10-bit case encoded to 71,429 bytes.

## Stage 3 — reference pictures and skip

- Added a sequence API. For 8–12 bits, use Main 4:4:4 12, an IDR every 256 pictures and one short-term reference. Use P skip only when the whole block matches in every plane, including the visible part of edge CTUs. All merge candidates have zero displacement. Other blocks use intra coding. Above 12 bits the stream remains intra only.
- During development, coding nonzero inter residuals with transform bypass reconstructed the input in OMVA but differed in ffmpeg 9.1, first Cb (40,33) of output picture 1 in 130×98 4:2:0. Explicit horizontal residual DPCM also differed. Neither experimental path is in this branch. No motion search, B pictures or lossy quantization.
- 15 standalone tests passed. Checked a rejected picture leaves the reference untouched, the last Cr sample participates in skip, and frame 256 resets POC and emits the same IDR. All 19 generated cases including a 257-picture sequence (311 frames in total) matched in both decoders with the standalone CLI. The 320×240 sequence dropped from 71,429 to 66,225 bytes at identical samples.

## Stages 4 and 5 — hostile inputs and speed

- 20,000 deterministic mutations of small plane sets and format parameters with overflow checks enabled. Byte changes, deletions, insertions, swaps, missing planes, excessive dimensions, depths and chroma formats. 3,070 encodes and 16,930 errors, no panics or timeouts, maximum 0.033 s for two frames and child peak RSS 8,448 KiB.
- Checked 23 temporary faults in scratch builds, including one in the batch API. All were detected. The standalone suite passed 16 tests and the generated driver still matched both decoders on 311 pictures. cargo clippy and cargo clippy --example hevc_encode were clean.
- A trial computing differences in rows saved only 2.2% in a pinned comparison and was removed. Kept scoped parallel encoding of up to four independently prepared pictures, reading the preceding lossless raw frame. The batch is validated before workers start. The CLI reduces the batch size for large inputs. Parallel and sequential output were compared byte for byte.
- Initial five-run medians in seconds for 4-frame 4:2:0 testsrc2, in order 1080p8, 1080p10, 2160p8, 2160p10. Serial 0.2254 / 0.2655 / 0.7751 / 0.9870. Parallel 0.1284 / 0.1424 / 0.5428 / 0.4959. Sum 2.2530 to 1.3095 s, down 41.9%. Other tests shared the machine.

## Final checks and matched-quality comparison

cargo test passed (602 tests), cargo test --example hevc_encode completed (no separate example unit cases), cargo clippy and cargo clippy --example hevc_encode were clean. python3 .claude/skills/verify/check.py hevc_encoder passed in 19.1 s for the component.

Each row uses the same four 4:2:0 testsrc2 frames at 24 fps. Times are wall seconds including file I/O, median of three interleaved runs on a shared four-core machine. ffmpeg 9.1 used libx265 with lossless=1, default settings or -threads 1 with pools=none, frame-threads=1 and wpp=0. The first output of each variant matched the raw samples via ffmpeg. Both Rust variants also matched via OMVA and produced byte-identical streams.

|Size/depth|Before s|After s|ffmpeg single s|ffmpeg default s|Rust bytes|ffmpeg single bytes|ffmpeg default bytes|
|---|---:|---:|---:|---:|---:|---:|---:|
|1080p 8|0.2523|0.2387|1.3013|1.9348|535861|460475|463613|
|1080p 10|0.2945|0.2233|1.9026|2.9518|746440|623168|635455|
|2160p 8|0.8993|0.4994|5.3562|4.6313|1964698|1705943|1714037|
|2160p 10|1.1027|0.7546|6.7972|5.6118|2742530|2360927|2373451|

Sum of medians fell from 2.5488 s to 1.7160 s (32.7%). Faster here, but 14.6–17.5% more bytes than default x265. Short synthetic clips favor limited search. No speed or size claim for other footage.

## Lossy extension 1 — transform and coefficient coding

Continues on the original branch. Extracted (8-319), (8-321) and Tables 9-26 to 9-31 from H.265 (01/2026). Verified all mirrored half-rows. Table sums before removing the bypass-only significance entries were 5,985, 1,489, 18,785, 11,106 and 2,405 for position, group, significance and the two level flags. Implemented integer forward and inverse transforms at sizes 8, 16 and 32, depth-adjusted scaling, the Table 8-10 chroma curve and position-dependent diagonal significance contexts. All 18 standalone tests passed, including row energy, constant reconstruction and the previous lossless tests. No lossy bitstream comparison at this stage.

## Lossy extension 2 — intra rate-distortion search

Added a separate LossyEncoder for 8- and 10-bit 4:2:0 with QP 0–51. Compare a 32×32 coding unit with four 16×16 units using distortion on all three reconstructed planes and CABAC bit positions. Evaluate planar, DC, horizontal and vertical predictions. Use reconstructed neighbours with the §8.4.4.2 substitution, smoothing and boundary rules. An isolated missing-neighbour test initially used the contents of an unavailable reference. Now return the midpoint for that case.

21 standalone tests passed. With a scratch reconstruction dump, all three plane outputs matched both OMVA and ffmpeg 9.1 byte for byte on 24 one-frame streams: testsrc2 at 32×32, 96×64, 130×98 and 320×180, both depths, QP 0, 26 and 42. This comparison checks the decoder loop, not equality with the source.

## Lossy extension 3 — motion and pictures in both directions

Implemented §8.5.3 spatial MVP and skip, scaled predictors, prediction from up to two prior anchors, reordered P/B pairs with forward, backward and combined prediction, and quarter-luma and eighth-chroma interpolation. Use a coarse diamond and diagonal search followed by half- and quarter-sample refinement, then evaluate the candidates with coded residuals. The search is local. A repeating vertical pattern on a horizontal ramp led to an eight-row local minimum. The quarter-sample unit test uses a pure horizontal ramp to isolate the fractional search.

24 standalone tests passed, including reference order, clipping and filter impulses. Repeated the 24 testsrc2 combinations from extension 2 with six pictures each. Every one of the 144 displayed reconstructions from the scratch driver matched both OMVA and ffmpeg 9.1 byte for byte.

## Lossy extension 4 — filtering and rate control

Added per-CTU rate-distortion selection of luma SAO band offsets (§8.7.3). Delayed filtering until the picture is complete, before retaining its samples for inter prediction. Chroma SAO and deblocking are disabled. Added average bitrate feedback on coded P/B pairs with a bounded reservoir. The CLI accepts optional `--qp 0..51` or `--bitrate bits_per_second fps`. The latter uses integer input fps for budgeting. There is no HRD, filler or guarantee on peak or short-window rate. Without options the CLI retains lossless operation.

26 standalone tests passed. The 144 reconstructions still match after SAO. The updated standalone integration run passed 19 lossless and six lossy cases. At 130×98, 8 frames, QP 12 / QP 39 / target 150 kb/s at 25 fps, output lengths were 32,184 / 3,843 / 10,156 bytes for 8 bits and 32,198 / 3,804 / 10,025 for 10 bits. Actual rates on the short target tests were 254 and 251 kb/s, overshooting due to the initial intra picture and gradual feedback.

## Lossy extension 5 — bounded search and faster transforms

Reordered the transform so that the inner loop updates independent coefficients, with constant tables for each size and direction. Zero input terms are skipped. Extend motion windows only at the border, filter contiguous runs, bypass integer phases, and stop scoring a candidate once its cost cannot beat the incumbent. Stop a partition search when accumulated distortion plus CABAC position reaches the whole-block cost. The bound respects existing tie breaking.

28 isolated tests passed, including direct matrix comparisons in both directions and a 10-bit corner impulse. 12,000 differential plane predictions and 4,000 motion searches matched the original. Standalone comparisons with both decoders passed the 19 lossless and six lossy cases. The 1080p 8-bit three-frame test at QP 28 decreased from 11.5705 s to 1.7754 s (median of three), with identical bitstream bytes. Other processes shared the machine.

## Lossy extension 6 — checks and comparisons

Three-frame testsrc2 4:2:0, QP 28, median elapsed seconds of three runs including I/O. Same stream bytes for baseline and optimized in all four cases. The interrupted 2160p8 timing resumed with the two missing runs. Baseline and optimized were measured during different levels of concurrent test activity. The measured reduction across the four medians was 79.2%. The ffmpeg columns are libx265 defaults with and without thread restrictions, not quality matched.

|Picture|Before|After|ffmpeg single|ffmpeg default|
|---|---:|---:|---:|---:|
|1080p8|11.5705|1.7754|1.8620|3.3449|
|1080p10|11.8905|3.1398|2.1696|3.8280|
|2160p8|35.8368|9.6646|6.9586|6.8987|
|2160p10|79.9046|14.3601|3.3568|1.0942|

Additional 260-frame 82×66 cases across the POC reset matched both decoders at QP 26 and target 70 kb/s, 25 fps. Actual rates: 70.14 and 70.42 kb/s at 8 and 10 bits. cargo test passed 613 tests before the last corner test, then cargo test --lib hevc_encoder:: passed all 28 component tests. Both clippy runs and the example build were clean. python3 .claude/skills/verify/check.py hevc_encoder passed in 14.4 s.

Motion and screen missed 1.3× at both depths and both quality metrics. Likely costs include the local ±32-pixel search, few intra directions, minimum 16×16 coding unit, fixed two-picture reordering and no screen-specific prediction. The measurements do not isolate their individual effects.

## HEVC matched quality on synthetic clips

Each clip has 16 256×144 4:2:0 pictures at 25 fps. The same synthetic scenes were quantized independently at 8 and 10 bits. Motion combines a panning textured background with a striped moving disk. Quiet has a slow exposure shift and a faint moving highlight. Grain adds independent noise each frame. Cuts switch texture and color every four frames. Screen scrolls antialiased text, updates a frame counter and moves a pointer.

FFmpeg n9.1-7-gb19b76de55-20261130 used libx265 defaults (CRF 28 confirmed in every log). All 10 reference and 47 Rust search streams decoded to identical raw samples via FFmpeg and OMVA, with exactly 16 frames each. FFmpeg measured PSNR average and SSIM All across Y, U and V against the original samples.
All 28 selected Rust QP outputs from the optimized encoder were byte-identical to their baseline streams on every timed run.

Matched bytes and wall seconds are linear estimates between consecutive Rust QPs bracketing each reference score separately. Timings include process startup and file I/O, excluding decoding and metrics. Reference and optimized times are medians of 3 runs per setting on a shared machine. Baseline times use one run per setting. Timing comparisons are approximate. Complete stream sizes include headers. Short synthetic clips can favor small headers or be dominated by process startup.

| Clip and bits | libx265 bytes | s | PSNR dB | SSIM |
|---|---:|---:|---:|---:|
| motion-8 | 8703 | 0.1708 | 40.302177 | 0.965877 |
| quiet-8 | 5115 | 0.0964 | 42.251129 | 0.970020 |
| grain-8 | 34559 | 0.1566 | 29.363665 | 0.719559 |
| cuts-8 | 9041 | 0.1006 | 39.945677 | 0.951895 |
| screen-8 | 10667 | 0.1024 | 37.924321 | 0.980168 |
| motion-10 | 8560 | 0.1083 | 40.322814 | 0.967636 |
| quiet-10 | 5358 | 0.0868 | 43.113393 | 0.974925 |
| grain-10 | 34987 | 0.1932 | 29.397091 | 0.722631 |
| cuts-10 | 9120 | 0.1694 | 40.044980 | 0.953675 |
| screen-10 | 10405 | 0.1265 | 37.382512 | 0.979693 |

### Matched PSNR

| Clip and bits | QP | Rust bytes | Size ratio | Baseline s | Optimized s | Time ratio |
|---|---:|---:|---:|---:|---:|---:|
| motion-8 | 27–28 | 11975 | 1.38× | 2.6940 | 1.5538 | 9.10× |
| quiet-8 | 24–25 | 3115 | 0.61× | 3.9183 | 1.3855 | 14.38× |
| grain-8 | 34–35 | 31812 | 0.92× | 9.2412 | 2.2329 | 14.26× |
| cuts-8 | 29–30 | 6287 | 0.70× | 7.9098 | 1.8145 | 18.03× |
| screen-8 | 29–30 | 24426 | 2.29× | 5.7441 | 1.4691 | 14.35× |
| motion-10 | 27–28 | 11598 | 1.35× | 3.6681 | 1.1789 | 10.89× |
| quiet-10 | 23–24 | 3400 | 0.63× | 3.6739 | 1.3148 | 15.15× |
| grain-10 | 34–35 | 31718 | 0.91× | 4.7710 | 2.0114 | 10.41× |
| cuts-10 | 29–30 | 6198 | 0.68× | 5.2440 | 1.2372 | 7.30× |
| screen-10 | 29–30 | 24825 | 2.39× | 4.3476 | 1.2175 | 9.62× |
| Total | | 155353 | 1.14× | 51.2120 | 15.4157 | 11.76× |

Across 10 bracketed clips, libx265 totaled 136515 bytes and 1.3110 s. Rust was within 1.3× the reference size on 6/10 and within 1.3× the reference time on 0/10.

### Matched SSIM

| Clip and bits | QP | Rust bytes | Size ratio | Baseline s | Optimized s | Time ratio |
|---|---:|---:|---:|---:|---:|---:|
| motion-8 | 25–26 | 14105 | 1.62× | 2.8552 | 1.3973 | 8.18× |
| quiet-8 | 24–25 | 3215 | 0.63× | 3.7928 | 1.3440 | 13.95× |
| grain-8 | 34–35 | 31966 | 0.92× | 9.2447 | 2.2379 | 14.29× |
| cuts-8 | 29–30 | 6469 | 0.72× | 7.6273 | 1.7532 | 17.42× |
| screen-8 | 22–23 | 36419 | 3.41× | 6.8198 | 1.6499 | 16.11× |
| motion-10 | 25–26 | 14139 | 1.65× | 7.0381 | 1.5944 | 14.73× |
| quiet-10 | 23–24 | 3455 | 0.64× | 3.8820 | 1.3239 | 15.26× |
| grain-10 | 34–35 | 32080 | 0.92× | 4.7507 | 2.0276 | 10.49× |
| cuts-10 | 29–30 | 6418 | 0.70× | 4.9107 | 1.3025 | 7.69× |
| screen-10 | 23–24 | 35782 | 3.44× | 4.8819 | 1.3219 | 10.45× |
| Total | | 184049 | 1.35× | 55.8033 | 15.9526 | 12.17× |

Across 10 bracketed clips, libx265 totaled 136515 bytes and 1.3110 s. Rust was within 1.3× the reference size on 6/10 and within 1.3× the reference time on 0/10.
## Lossy hostile inputs and fault injection

Standalone Rust 2021 scratch builds used overflow checks. The hostile driver used optimization level 3, a fixed seed of `0x5783014a9a` and 20,000 cases. Each case constructed a fresh lossy encoder and submitted a three-picture batch when the format and rate settings allowed it. The middle picture carried sample changes, swaps, truncations, insertions, absent or extra planes, or out-of-range values. Other cases varied width, height, depth, chroma, QP, bitrate and frame rate. Extreme sizes included 8192×4352 with undersized planes, 8192×4354, and u32::MAX dimensions. No large frame allocation was required. The driver checked each expected success or rejection, output count and nonempty access units, or error code and message.

- 4,000 encoded (2,005 QP, 1,995 bitrate), 16,000 rejected. The maximum was 132.786295 ms in case 12,503. Timing covers encoder construction and the attempted batch, excluding test data generation. The per-case threshold was 10 s.
- Child peak RSS 8,448 KiB (Linux RUSAGE_CHILDREN). No panic, timeout or unexpected result.
- In a separate run the first 100 accepted cases (43 at 8 bits and 57 at 10 bits, 49 QP and 51 bitrate) were decoded with OMVA and ffmpeg 9.1. All 300 pictures matched the encoder's reconstructed visible samples in display order in both decoders. For the remaining 3,900 accepted batches only the output count and nonempty access units were checked.

The optimized snapshot passed all 27 unit tests available before corner_impulse was added. All 32 temporary faults were detected. Each fault was compiled separately from a clean copy. The first 24 checks used the in-module unit tests. The last eight used dual_decode_96x64_qp26, a scratch comparison of six 8-bit 4:2:0 testsrc2 pictures at 25 fps with the encoder's reconstructed samples. The unmodified stream matched in both decoders.

|Planted fault|Failing test|
|---|---|
|Invert mirror sign of transform basis|normalization|
|Delay chroma curve by one QP|chroma_curve|
|Raise chroma QP above the table by one|chroma_curve|
|Underestimate depth adjustment|chroma_curve|
|Double second forward shift divisor|normalization|
|Halve final inverse shift divisor|normalization|
|Allow QP 52|quality_bounds|
|Admit 9-bit lossy samples|quality_bounds|
|Accept 4:2:2 in 4:2:0 mode|quality_bounds|
|Choose preceding angular candidate one step too far|mode_prediction|
|Choose planar twice in candidate list|mode_prediction, quality_changes_rate_and_error|
|Reduce DC border weight|mode_prediction|
|Halve vertical boundary correction|mode_prediction|
|Discard previous anchor too soon|reordered_access_units|
|Advance picture order count by two|reordered_access_units|
|Allow zero frame rate|feedback|
|Lower reservoir cap|feedback|
|Reverse feedback correction|feedback|
|Shift SAO lookup by one band|wrap_and_clip|
|Invert SAO offset signs when applying|wrap_and_clip|
|Reduce a quarter-luma tap by one|filters|
|Reduce an eighth-chroma tap by one|filters|
|Remove quarter-sample refinement|quarter_motion|
|Ignore temporal direction in vector scaling|quarter_motion|
|Clear slice SAO flag|dual_decode_96x64_qp26 (OMVA rejected, ffmpeg differed)|
|Swap P and B slice types|dual_decode_96x64_qp26 (OMVA rejected, ffmpeg differed)|
|Signal one QP too low|dual_decode_96x64_qp26 (OMVA rejected, ffmpeg differed)|
|Reverse sign bits of SAO offsets|dual_decode_96x64_qp26 (OMVA differed, ffmpeg differed)|
|Reverse motion difference sign bits|dual_decode_96x64_qp26 (OMVA differed, ffmpeg differed)|
|Reverse split decision bit|dual_decode_96x64_qp26 (OMVA rejected, ffmpeg differed)|
|Signal explicit chroma mode without its bins|dual_decode_96x64_qp26 (OMVA rejected, ffmpeg differed)|
|Omit P access unit before B picture|dual_decode_96x64_qp26 (OMVA rejected, ffmpeg differed)|

## Next

No merge requested. Review the motion and screen size gaps and the speed results above.
