# VP9 decoder progress

Branch `codex/vp9-decoder` from main at 1ef8eef. The specification, input streams and scratch drivers stay outside the repository.

## Stage 1 — chunks, headers and display schedule

- Read the [WebM VP9 Bitstream & Decoding Process Specification v0.7](https://storage.googleapis.com/downloads.webmproject.org/docs/vp9/vp9-bitstream-specification-v0.7-20170222-draft.pdf), §§6.1–6.2, 6.4, 7, 8.2 and 8.9–10, Annexes A and B. Implemented chunk boundaries, headers, tile partitions, reference refresh and redisplay, probability context initialization and inherited filter and segment parameters. No pixel output yet. The public decoder reports unsupported reconstruction.
- Listed [WebM project data](https://storage.googleapis.com/downloads.webmproject.org?prefix=test_data/libvpx/vp9&max-keys=1000) through the last page. Downloaded all 746 streams and 727 MD5 lists and checked all 1,473 ETags. Used ffmpeg 9.1 with -copyinkf and stream copy to rewrap WebM packets into IVF, including vp90-2-13-largescaling.ivf which starts with an EBML header. A scratch Rust driver passed each packet to the header path. 743 schedules match the listed dimensions and counts, or IVF dimensions and packet counts where no labels were available. The 19 long streams without lists account for 390,518 shown frames. Prepared per-frame ffmpeg reference comparisons separately.
- vp90-2-15-fuzz-flicker.webm fails at chunk 4. Its 17 bytes end in 0xd5, forbidden by §9.2.3, and are too short for the implied 20-byte index. Both ffmpeg decoders report errors. vp90-2-15-segkey_adpq.webm has 852×480 samples at the start despite the 1280×720 labels. The first picture check with ffmpeg's native VP9 decoder gives 613,440 bytes and the listed digest. vp90-2-22-svc_1280x720_3.ivf signals three shown frames per chunk (60 outputs per §§5.26 and 8.9). Its list covers only the 20 top-layer pictures, as returned by libvpx. Native ffmpeg outputs 60.
- Even before testing this decoder's pixels, ffmpeg's native VP9 decoder reproduced only 535 of 727 lists. Several series predate July 2013. Keep every stream in the comparison, including the older files.
- `cargo test --lib vp9::` passed six tests and `cargo clippy` was clean. Five temporary faults in sign, refresh, profile and the two size byte orders were detected.

## Stage 2 — Boolean partitions and probabilities

- Implemented forward updates, context reset and save, branch counts and backward adaptation including the post-key coefficient factor. Extracted 75 numerical tables from §§6, 8, 9 and 10 with a Python script, including 2,051 entries in the initial model. Checked shapes, scans, filter sums, unused probability slots and positional sums. The modules are test-only until the tile decoder uses them.
- A scratch driver consumed compressed headers through Boolean exit on all 746 inputs, with the same three schedule observations as stage 1. No tile counts yet. All 19 long inputs passed the header checks. No new errors.
- `cargo test --lib vp9::` passed 11 and `cargo clippy` was clean. Five more scratch mutations were detected.

## Stage 3 — intra blocks and coefficients

- Added tile recursion, ten intra predictions, dequantization, all inverse transforms and coefficient decoding (§§6.4, 8.5–7, 9.3). The fixed key partition table reproduces generated key frames. The conditions for the two tables appear reversed in §9.3.2. Filtered and inter pictures return unsupported at this stage. Added an IVF example with raw output or per-picture MD5.
- `cargo test --lib vp9::` passed 14, including each transform frequency against trigonometric definitions and directional predictions on ramps. `cargo test --example vp9_decode` passed the digest test. Clean `cargo clippy`. `python3 tests/vp9/run_tests.py` matched all 13 generated lossless pictures including odd dimensions and four profiles.
- ffmpeg 9.1 gave the same bytes with or without -skip_loop_filter all. In scratch IVF copies with the six filter level bits set to zero, 12 more lossy key pictures matched the pre-filter reconstruction. Original filtered pictures still differ (first luma row, byte 30 for 210×158 profile 0). Five more planted faults caught.

## Stage 4 — inter prediction

- Added reference selection, temporal segment maps, spatial and previous motion fields, vector differences, sub-block chroma averaging, scaling, interpolation and compound prediction (§§6.4–5, 8.5.2, 9.3). Saved pictures and contexts change only on success for the whole chunk.
- A scratch Rust driver decoded four generated sequences (18 frames each) with motion, two tile rows, and no lookahead. Every sample matched ffmpeg 9.1 in lossless mode. The same four comparisons at CRF 26 with filter levels set to zero in both inputs matched another 72 pictures. The original filtered streams still differ. Added the lossless cases to the generated tests.
- `cargo test --lib vp9::` passed 17 tests. Clean `cargo clippy`. Five more temporary faults were detected.

## Stage 5 — loop filtering and implicit motion probabilities

- Implemented §8.8 in superblock order with reference and segment adjustments, edge masks, clipped narrow and wide filters, and the partial chroma edge rules. The 16 generated sequences from stages 3 and 4 now match unmodified ffmpeg 9.1 output, all 168 frames including the original CRF 23 and 26 streams.
- Initial comparisons caught a backward adaptation error. In vp90-2-02-size-66x08 the sixth chunk had nonzero tile padding after five correct frames. §9.3 counts a precision bit of one even when §9.3.1 returns a constant. §8.4.4 adapts these nodes only if the frame allows high precision. After the correction the stream matches all ten checksums, as do the 132×132 and sharpness-3 cases. Added a regression checking both the count and the unchanged bit position.
- `cargo test --lib vp9::` passed 19, clean `cargo clippy`. Three more faults detected. The full comparison is running. Some older files already differ, including vp90-02-size-66x64 from picture 4, where ffmpeg also first differs.

## Stage 6 — tiles, reference slots and layered display

- All 72 listed tile, resize and SVC streams in groups 08, 14, 21 and 22 of the -2- series match all 2,090 listed digests. They display 2,130 pictures. For vp90-2-22-svc_1280x720_3 the top layer matches all 20 listed digests, and all 60 pictures across the three layers match the native decoder. All 150 pictures in segkey_adpq match despite the size labels.
- Added tests for uneven and empty tile rows and redisplay after a size change. Generated 2×4 tiles with backward adaptation and sharpness 7, 4×2 tiles with error resilience, and two-pass alternate reference pictures. Scratch comparisons matched ffmpeg for 20, 20 and 32 displayed pictures respectively. The two-pass test encoded 34 frames, with hidden frames and compound selection.
- `cargo test --lib vp9::` passed 21 tests, clean `cargo clippy`. The full 727-list run has finished, including old stream mismatches.

## Stage 7 — profile coverage and listed comparisons

- Added generated full-range 12-bit 4:4:4, 10-bit 4:4:0 and 4:2:2, and planar RGB. `python3 tests/vp9/run_tests.py` passed all 26 cases in 12.3 s with the release binary built. All eight official 10/12-bit group 20 streams match, including both asymmetric subsamplings.
- Compared every one of the 727 lists. 536 complete matches, 7,519 of 13,593 listed pictures. This includes every one of the 535 lists reproduced by ffmpeg 9.1's native decoder, plus the top-layer list. Results by stream and first difference are in the PR. Kept all failures in the denominator.
- 188 differences are in vp90-00 (110), vp90-01 (50) and vp90-02 (28). Their WebM encoder tags are v1.2.0 builds 3070, 3089, 3180 or 3184. Neither ffmpeg decoder reproduced those lists. A version mismatch is plausible but unproven. No attempt to guess a legacy bitstream variant.
- The two remaining profile 1 yv444 files have identical IVF bytes after remuxing. The first frame exceeds the §8.6.2 signed coefficient limit at superblock (15,5), bit 610578 of tile 0. Both ffmpeg decoders reject them too. The last exception is the truncated fuzz-flicker index from stage 1. No conformance check relaxed.

## Stage 8 — hostile input

- Used an overflow-checked optimized scratch driver with 71 seeds (49 official dimension cases and 22 generated streams), mutating one of the first three chunks. Split 20,000 cases evenly between byte changes, deletions, repetitions and exchanges, including header-focused cases. 377 returned pictures and 19,623 returned errors. No panic or 10 s timeout. Maximum 186.31 ms, peak process RSS 8,448 KiB. Successful mutations are not asserted to preserve the intended pixels.
- Added a unit test that corrupts the last tile of the second frame of a superframe. The first frame must not leak into a saved slot. Checked five damaged IVF inputs against the example and verified that its existing output survives. `cargo test --lib vp9::` passed 22, clean `cargo clippy`.

## Stage 9 — performance

Used four generated 12-frame testsrc2 sequences at 24 fps, 4:2:0, CRF 27, libvpx-vp9 realtime speed 6 with two six-picture groups, four tile columns and two rows. Median of three wall times in seconds, including IVF and raw output to disk, excluding the SHA-256 check of the whole output after each run. All hashes matched native ffmpeg 9.1. Release baseline and standard library scratch builds of the same example with opt-level 3, fat LTO, one codegen unit and overflow checks. The comparison jobs were paused for this timing run.

| Version | 1080p 8 | 1080p 10 | 2160p 8 | 2160p 10 | Sum |
|---|---:|---:|---:|---:|---:|
| ffmpeg -threads 1 | 0.1268 | 0.3035 | 0.4719 | 1.1502 | 2.0524 |
| ffmpeg default | 0.1070 | 0.1105 | 0.2738 | 0.6823 | 1.1736 |
| Stage 8 | 1.8543 | 2.3316 | 8.2824 | 7.7545 | 20.2228 |
| A | 1.3876 | 1.5286 | 5.3763 | 6.9214 | 15.2139 |
| B | 0.8081 | 0.9503 | 3.5534 | 3.1182 | 8.4300 |
| C | 0.7030 | 0.6812 | 3.1256 | 2.7826 | 7.2924 |
| D | 0.5513 | 0.6054 | 2.2433 | 2.5283 | 5.9283 |
| E | 0.4078 | 0.4724 | 1.9374 | 1.6828 | 4.5004 |
| E repeat | 0.3620 | 0.4081 | 2.0346 | 2.1289 | 4.9336 |
| F | 0.4038 | 0.4096 | 1.9240 | 1.8318 | 4.5692 |

- A reuses edge decisions along runs and slides the filter sum. B adds direct copies for integer motion inside the reference. C tried skipped inter, constant intra rows and DC-only transforms on top of B. It missed 5% in an initial simultaneous run (9.2258 to 9.3676), hence the separate branch of measurements.
- D adds up to four independent groups of tile columns to B, with per-worker probability counts. E adds two-way decode across key frames to D in the example. Tile row dependencies are kept. Output remains in display order.
- F adds C's shortcuts to E, retained after a separate paired measurement showed a 7.4% improvement. Both 1080p cases slowed slightly in that pair. The final sum is 77.4% below stage 8 but still 2.23× the single-threaded ffmpeg time and 3.89× default. The test has frequent key frames. The gain may be smaller with long groups or one tile column. The worker also needs more memory.
- Added tests of serial versus parallel tile counts, context continuity and the separate cosine rounding points. The temporary harness passed 24 tests and the optimized F example passed the 27 generated cases. D reproduced all 727 previous comparison results. Full suite, release verification and replay of the published comparisons are running, as are 19 full-length ffmpeg comparisons with no published lists.

## Optimized decoder verification

- Repeated all 727 listed comparisons. Both the sorted comparison report and all per-picture digest files matched the pre-optimization run exactly (`diff` and `diff -qr`). This includes the 191 outstanding differences from the distributed lists.
- `cargo test` passed 653 tests, `cargo test --example vp9_decode` passed one, `cargo clippy` had no warnings and `python3 .claude/skills/verify/check.py vp9` passed in 39.8 seconds.
- Repeated the 20,000 damaged inputs. 377 returned pictures and 19,623 returned errors, with zero panics or timeouts. Longest 1.101 s with concurrent comparisons, peak RSS 8,448 KiB.

## Full-length verification

All 19 WebM project streams without published picture checksums completed. Compared every displayed frame from the optimized Rust decoder against native VP9 decoding by ffmpeg 9.1, using per-picture MD5s of the raw planar samples. All 390,518 of 390,518 frames matched at their display positions with identical counts. The PR lists these separately from the 727 published lists. This completes the comparison of 746 distinct inputs, without resolving the 191 published-list discrepancies described in stage 7.

## Next

No merge. The remaining discrepancies and reasons are in stage 7. Keep coefficient precision and superframe checks enabled.
