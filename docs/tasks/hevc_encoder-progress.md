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

## Next

Complete the matched-quality, timing and robustness checks.
