# AV1 decoder progress

Branch `codex/av1-decoder`, based on main at 5c0f79d. Source: AV1 Bitstream & Decoding Process Specification, AOMediaCodec/av1-spec revision 5e04f3f. The text, streams and scratch tools stay outside the repository.

## Stage 1 — header and display schedule

- Low-overhead OBUs, operating point 0, sequence and frame headers, tile layout and groups, reference slots and their inherited parameters. Display uses the highest spatial layer present for scalable inputs.
- The AOM bucket listing had 242 IVF and two MKV streams, excluding .orig. Verified all 488 downloaded files against the listing's ETags. For the two MKVs CI ffmpeg 9.1 copied the packets into IVF without re-encoding. A scratch Rust driver called the header parser and collected the upscaled width and height of each scheduled output. A Python script compared each list in order against the dimensions in the corresponding .md5 file. All 244 schedules match, covering 627 pictures.
- Two files have inconsistent level declarations. av1-1-b8-22-svc-L2T1.ivf and av1-1-b8-22-svc-L2T2.ivf signal level index 1 for operating point 0 (278,784 samples) but show 1280×720 (921,600 samples) eight times each. The parser can inspect their headers. The level check rejects these pictures before allocation. The corresponding -2 versions signal index 5 and pass. Only the level bits differ and the lists of picture hashes are identical. Keep this distinction when checking pixels.
- Seven AV1 unit tests and cargo clippy --lib passed on Linux. Five temporary faults in leb128, tile ranges, order hints, reuse of a hidden key frame and level limits were detected.
- No pixel comparisons yet. The public decoder reports unsupported tile reconstruction for pictures.

## Stage 2 — symbol decoder and tables

- Extracted all 159 numerical tables of §9 with a Python script using the dimensions in §§3 and 6. Split_Tx_Size has a missing comma between TX_32X32 and TX_4X8 in the Markdown. Treating the newline as a separator gives the specified 19 entries. All 32 scan permutations and 4,011 distributions in the 96 default CDF tables passed the generator checks.
- Implemented §8.2 normalization, padding and termination, adaptive counts, quantizer-dependent initialization and reload. Tested each of 1,501 active distributions across the quantizer boundaries. The symbol and table modules are built for tests until stage 3 connects the tile reader.
- Thirteen AV1 tests passed. A scratch copy with each of five changes failed as expected (interval boundary, adaptation threshold, repeated scan position, equal adjacent probabilities and ignored stop bit).
- cargo clippy passed. The additional cargo clippy --lib --tests failed on disallowed methods in existing test code outside the task.

## Stage 3 — intra reconstruction

- Added partitions, segmentation, delta quantizers, intra predictors including recursive filters, palettes and chroma from luma, intra block copy with displacement checks, transform splitting, coefficients, quantization matrices, inverse transforms and lossless reconstruction. The IVF example writes raw samples or per-picture checksums. The two monochrome reference lists hash neutral chroma too, unlike the raw output.
- Linux, ffmpeg 9.1. A scratch driver compared 204 single-picture libaom streams byte for byte with dav1d, with deblocking, CDEF and restoration off. All matched. The set includes six pixel formats, odd dimensions, CRF 0 and 27, 60 matrix cases and 24 screen cases. Three screen streams initially failed. Comparing blocks in decode order isolated sub-8 chroma palettes on the right and bottom edges. The map must include at least four columns and rows. The palette test covers the right edge.
- The release example matched all checksums for av1-1-b8-16-intra_only-intrabc-extreme-dv.ivf, including the extreme displacement. Eight other first pictures matched (8-bit size-32x16 and quantizer-00 through -03, 10-bit quantizer-00 and both monochrome streams). The other pictures require later stages. Of 627 expected checksums, 10 produced, 10 matching. No claim for the other 617.
- cargo test --lib av1:: passed 18 tests. cargo test --example av1_decode passed RFC 1321 checks. cargo clippy --lib reported eight dead-code warnings for tables and fields pending use in stages 4–6. python3 tests/av1/run_tests.py passed all five generated cases. Six scratch faults were detected in prediction, segmentation, transforms, palettes and copy displacements.

## Stage 4 — inter reconstruction

- Save reference samples, motion fields, segmentation maps and tile probabilities. Implement spatial and temporal candidate search, scaled interpolation, global and local warping, overlapped prediction, inter-intra, distance, difference and wedge masks. Generated interpolation tables from §7.11.3 and checked all tap sums.
- Compared 108 generated libaom streams (60 × 12 and 48 × 16 frames, 1,488 pictures) against dav1d with deblocking, CDEF and restoration disabled. All matched. Includes 2×2 tiles, 161×123, adaptive quantization and six pixel formats. A scratch driver compared the 17 pictures produced so far on the AOM set against their checksums. Four streams complete (quantizer-00 in both depths, 8-bit quantizer-01 and extreme-dv). No mismatching sample found in these checks. The official resized references still need the filter pipeline.
- cargo test --lib av1:: passed 22 tests. cargo clippy --lib reported four unused items. python3 tests/av1/run_tests.py passed eight cases. Four scratch faults in scaling, temporal projection, distance and shear were detected after adding a missing boundary test for the second shear inequality. After preserving the original per-cell segment map when no update is signalled, reran the 22 tests and 108 comparisons in the scratch driver.

## Stage 5 — frame filtering

- Implemented vertical and horizontal deblocking, direction search and CDEF, super-resolution, arithmetic-coded restoration parameters and both Wiener and self-guided restoration. Stripe boundaries use upscaled samples from before CDEF. Added the §7.16 coefficients to the table generator and checked their sums.
- Compared 72 libaom streams in six formats (5 pictures each) with dav1d. All 24 with deblocking alone, all 24 with CDEF and all 24 with restoration enabled matched. Also verified six pictures of SVT-AV1 with super-resolution. trace_headers confirmed use_superres and coded_denom 3. The libaom build did not accept superres-mode.
- With grain off, a scratch driver matched the AOM checksums on 240 complete streams (591 pictures), including both resizes and the conforming scalable streams. Both 23-film_grain-50 files matched dav1d with -filmgrain 0 on all 20 pictures, but their hashes include synthesis. Both level failures from stage 1 remain. No other differences.
- cargo test --lib av1:: passed 25 tests, cargo clippy --lib had three unused tables. python3 tests/av1/run_tests.py passed 11 comparisons. Scratch faults in wide filter tap weights, CDEF attenuation and stripe boundary selection were detected.

## Stage 6 — synthesis, high depth and monochrome

- Added §7.18.3 grain templates, autoregression, interpolated scaling, stripe overlap, clipping and synthesis on displayed pictures only. Reference slots hold ungrained samples. Decoder::new(false) skips synthesis. Both official film grain streams now match all 20 reference hashes. 48 generated libaom streams using film-grain-test 1 through 16, 8, 10 and 12 bits, three pictures each, match dav1d.
- cargo test --lib av1:: passed 26 tests and cargo clippy was clean. python3 tests/av1/run_tests.py passed 13 generated cases.
- Ran the release example with --md5 on every listed stream. 611/627 pictures matched on 242 streams. 239 lists were textually identical. Three 22-svc lists omit the IVF extension and revision suffix in their labels. All their picture digests matched. Address the naming convention in stage 7.
- The two nonconforming level declarations from stage 1 still prevent a 244-stream pass. Annex A explicitly applies MaxPicSize to each operating point of a scalable stream. The check stays in place.

## Stage 7 — profiles and scalable streams

- A scratch driver compared 32 libaom streams (256 pictures) with both dav1d and libaom via ffmpeg 9.1. All three decoders agreed. Formats were 4:4:4 and 4:2:2 at 8, 10 and 12 bits, plus 12-bit 4:2:0 and monochrome. Each used 127×115 and 256×192, both lossless and CRF 30. Added eight profile cases to the component suite.
- Kept the original layer label for revised scalable files when printing picture checksums. cargo test --example av1_decode passed both tests. python3 tests/av1/run_tests.py passed 21 cases, including the eight new comparisons with both decoders.
- All 242 conforming lists now match the release example line for line (611 pictures). The three conforming SVC streams select operating point 0 and display eight pictures each. The original L2T1 and L2T2 remain invalid under Annex A.

## Stage 8 — hostile input

- Enforced sequence identity except for operating parameters, distinct operating points, frame and layer order, one display per coded layer, metadata and padding bounds, and 4:2:2 partition restrictions. A failed temporal unit publishes neither reference refreshes nor a partial sequence change. Legacy SVC base frames without extension headers use the inferred zero IDs per §6.3.2. The five AOM 22-svc streams omit those base extensions despite §7.5. This decoder does not certify all timing, metadata semantics or Annex A rate constraints.
- Tested 20,000 deterministic mutations of AOM and generated IVF temporal units in a scratch Rust harness with overflow checks. Flips, deletions, repetitions and exchanges, including adjusted OBU lengths and up to two clean preceding units. 575 accepted, 19,425 errors, zero panics or ten-second overruns, longest 129 ms, peak RSS 8,576 KiB on Linux. This measures the selected corpus, not all possible inputs.
- `cargo test --lib av1::` passed 29, `cargo clippy` clean. `python3 tests/av1/run_tests.py` passed 21 comparisons and six negative cases including preservation of existing output. Scratch driver matched 465 generated streams and 242 AOM streams. The same two invalid level declarations remain. Three more temporary faults detected in grain overlap, scalability mode and operating point checks.

## Stage 9 — speed

- For unit sampling steps, specialize the two interpolation passes by phase and use the identity taps directly for integer motion. Filter CDEF rows in groups of four or eight samples. The x86-64 release disassembly of subpel includes packed integer adds, multiplies and shifts.
- Decode large pictures with independent tile rows on two threads. Workers own disjoint rows of samples and block state, read shared references and combine the restoration map and context update tile before filtering. In the IVF example, try a second decoder in a 16-packet batch when a sequence header is present. Require a shown key and fall back to the original references if the second group depends on them. Limit read-ahead by the number of decoded samples. Emit in order.
- Linux, four-CPU quota, CI ffmpeg 9.1. Median wall seconds for three runs including startup and writing a regular raw output file. Each input contains 16 frames of testsrc2 at 30 fps, 4:2:0, SVT-AV1 preset 10, CRF 32, GOP 8, lp=4:tile-columns=1:tile-rows=1. Every timed output matched the corresponding dav1d SHA-256. The threshold is a 5% reduction in the sum of the four medians from the preceding Rust build. The shared host has timing noise, and small differences for a single format are inconclusive. In particular, parallel tile rows alone were slower on both 8-bit runs.

| Build | 1080p 8 | 1080p 10 | 2160p 8 | 2160p 10 | Total | Change in total |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| ffmpeg -threads 1 | 0.236 | 0.265 | 0.574 | 1.214 | 2.290 | — |
| ffmpeg (default) | 0.090 | 0.142 | 0.255 | 0.474 | 0.961 | — |
| Stage 8 | 3.607 | 3.426 | 10.882 | 12.344 | 30.259 | — |
| Constant interpolation phase | 2.251 | 2.182 | 6.697 | 7.510 | 18.640 | -38.4% |
| CDEF row lanes | 1.948 | 1.935 | 5.859 | 7.504 | 17.246 | -7.5% |
| Parallel tile rows | 1.958 | 1.895 | 6.008 | 6.066 | 15.927 | -7.6% |
| Parallel frame groups | 1.364 | 1.245 | 4.557 | 4.730 | 11.896 | -25.3% |
| Parallel CDEF bands (discarded) | 0.999 | 1.160 | 4.931 | 4.797 | 11.887 | -0.1% |

- The last experiment added less than 5% overall on a rerun after the other tests finished. Removed it. The retained frame group build reduces total time by 60.7% from stage 8, still 5.2 times the single-thread ffmpeg time and 12.4 times its default time. Peak RSS in the retained timing series reached 617,576 KiB at 2160p. Memory and speed outside this workload were not benchmarked.
- `cargo test -j 2` passed 636 tests including 29 AV1 tests and completed rustdoc. `cargo test --example av1_decode` passed both tests. `cargo clippy` was clean. `python3 .claude/skills/verify/check.py av1` passed in 48.6 s for the component (23 generated comparisons, a repeated sequence header that needs preceding references, and six errors). Also compared four tiled libaom streams in 8-, 10- and 12-bit formats with dav1d. Two further injected faults changed the expected bytes.
- Repeated the 20,000 mutations with overflow checks. 575 accepted, 19,425 errors, no panic or timeout, longest 280 ms, peak RSS 8,576 KiB. The release CLI still matches 242/244 official lists exactly (611/627 pictures). The two Annex A failures from stage 1 remain open. No macOS or Windows run.
