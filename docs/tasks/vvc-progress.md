# H.266 decoder

## Stage 1 — syntax and output order, with exceptions

- Implemented RBSP reading, VPS, SPS, PPS, VUI, field and hash SEI extraction, tile and slice mapping, picture and slice headers, reference lists, POC and Annex C.5.2 output order. The public decoder returns an unsupported error at reconstruction. No placeholder pictures are returned.
- Read [H.266 (01/2026)](https://www.itu.int/rec/T-REC-H.266-202601-I/en) §§6–8 and Annexes A–C, H.274 (01/2026) §§7, 8.8, 8.16 and H.273 (07/2024) Table 7. Used the [ITU exchange](https://www.itu.int/wftp3/av-arch/jvet-site/bitstream_exchange/) directories VVC/FDIS_r1, VVC2ndEd/FDIS and VVC3rdEd/DIS. No media or standards checked in.
- 1,112 archives, 444 distinct coded streams by digest. A temporary Rust driver recorded the POC and cropped dimensions at output instead of reconstructing samples. 431 distinct streams matched a complete base-layer .opl schedule (32,207 pictures). Full-list matches by edition were 275/283, 404/411 and 409/418. GDR_A_2 includes the GDR picture itself when the recovery interval is zero, following §7.4.3.8, Annex A.3.1 and the published outputs. The literal GDR exclusion in §8.1.2 does not distinguish that case.
- Rejections: LTRP_A_3 at AU 21 and RPL_A_2 at AU 7 signal temporal id 1 above SPS maximum 0. RAP_B_1 and RAP_B_2 begin with a suffix SEI before any VCL (§7.4.2.4.4). STILL_B_1 has STSA slices flagged as GDR after the first picture. VPS_C_2 and VPS_C_3 signal no output layer in OLS 2 (§7.4.3.3). Keep these failures visible.
- No base-layer .opl rows for SPATSCAL444_A_2/_3, SPATSCAL_A_3/_4, ILRPL_B_1 or OLSMultiProfile_B_2. Check base output against available per-layer digests at reconstruction. The first-edition STILL444_B_1 list has only the first picture, which matches, later lists cover all five.
- Tested six temporary mutations in separate scratch builds. All six were detected.
- `cargo test --lib vvc::` passed 17 tests. `cargo clippy --lib` reported nine dead-code warnings for fields and methods awaiting reconstruction.

## Stage 2, part 1 — CABAC and adaptation parameters

- Extracted Tables 52–126 from the H.266 PDF text. All table lengths agree with Table 51. The 1,097 initialization values sum to 31,128. The shifts sum to 6,907 before sharing them across slice types. Implemented the two probability states, arithmetic decoding, bypass and termination, and bounded binarizations.
- Added filter parameters, LMCS curves and scaling list decoding, including deferred suffix APS updates. Repeating all 444 schedule comparisons with APS parsing produced an identical report.
- 24 module tests passed in a standalone rustc test harness. Three further scratch mutations failed the expected tests. This is an intermediate step, not a claim of sample decoding.

## Stage 2, part 2 — coding trees and sample reconstruction

- Added split rules and contexts, quantization groups, regular and transform-skip coefficients, joint chroma, inverse quantization and integer kernels, BDPCM, ordinary directional, planar, DC and cross-component prediction. Extracted transform tables from H.266 §8.7.4 and interpolation weights from Table 25. Added CTU filter syntax. Pending filters still give an error where they can affect the result.
- Standalone rustc harness passed 34 module tests. Seven more scratch faults each failed an independent test. In a temporary Annex B driver, three of four 128×128 10-bit signals made with ffmpeg 9.1 libvvenc (midpoint, grey and red) matched all 49,152 bytes each. The fourth, testsrc2, reached IBC at bit 437 in the first CTU. These are synthetic probes, not conformance results.

## Stage 2, part 3 — block copy, MIP, LMCS and picture hashes

- Added intra block copy with virtual buffer and history, matrix prediction (weights from equations 276–305), luma mapping and chroma residual scaling. Validate embedded hashes on uncropped planes per H.274 §8.8, including CRC, checksum and MD5 from [RFC 1321 §3](https://www.rfc-editor.org/rfc/rfc1321#section-3). The original testsrc2 now reaches the filter stage.
- A temporary Annex B driver compared 40 single-picture testsrc2 encodes against ffmpeg 9.1, all byte-exact. Used 128×128, 256×192, 192×136 and 320×240, five libvvenc presets, QP 19 and 37, 10-bit 4:2:0, QPA, deblocking, SAO and ALF disabled. Fixed the second nonzero reference index (§7.4.12.5) and shared four-column prediction for thin vertical ISP strips (§8.4.5.1). Added regression tests.
- A first-picture pass requiring embedded hashes matched all planes of BOUNDARY_A_3, DMVR_B_4, LOSSLESS_A_3 and the sixteen ENT high/main tier streams (including 4:4:4). Only the first picture of each was tested here. Other streams still reach unfinished features.
- Standalone rustc harness passed 40 module tests. Five further temporary mutations were detected.

## Stage 2, part 4 — palettes, Annex B and initial end-to-end tests

- Added palette prediction, reuse, run contexts and escape levels, including wavefront synchronization. Added the Annex B example with raw output and a strict --check mode. Added five generated libvvenc conformance probes, still with loop filters disabled.
- First-picture triage across all 444 distinct streams, rerunning affected cases after adding LMCS and palettes: 19 verified by embedded hash, 355 reached pending SAO or ALF, 63 reached pending deblocking, 3 reached inter prediction (GDR_B_2, GDR_C_2, GDR_D_1). RAP_B_1/_2 and VPS_C_2/_3 still fail their syntax checks. No picture matches are claimed for streams stopped at a filter. Five first pictures without embedded hashes were retried without requiring SEI.
- 41 standalone module tests and cargo test --example vvc_decode (1 test) passed. python3 tests/vvc/run_tests.py matched all five generated pictures against ffmpeg 9.1, including a partial CTU. Verified MD5, CRC and checksum, and detected both a missing hash and a corrupted Cr digest. The library build has eight dead-code warnings pending later stages.

## Stage 3, part 1 — translational prediction

- Retain uncropped references and an 8×8 collocated motion field for the DPB. Added merge, AMVP, motion history, symmetric differences, MMVD, motion precision, subblock residual partitions, weighted prediction, interpolation tables from §§8.5.6.3.2 and 8.5.6.3.4 and scaling-window coordinates.
- 45 standalone module tests passed. Six synthetic 128×128 sequences of six frames each (still and moving, faster through medium presets) matched every picture hash and ffmpeg 9.1 display-order bytes. Disabled loop filters, DMVR, BDOF, affine motion, SbTMVP, CIIP and geometric partitioning to isolate the translational path. The same sources with advanced modes enabled still encounter unsupported tools.
- python3 tests/vvc/run_tests.py now also tests one such sequence. All six cases matched. Five dead-code warnings remain.

## Stage 3, part 2

- Added decoder-side motion refinement, bidirectional optical flow, combined planar/inter prediction, geometric partitioning and subblock temporal predictors (§§8.5.3, 8.5.5–7).
- Standalone Rust harness passed 47 VVC unit tests. Compared 30 six-picture 128×128 sequences to ffmpeg 9.1, using frozen and moving patterns, three presets and five tool configurations. All 24 with affine disabled and four of six with it enabled matched all planes byte for byte. The fast and medium moving patterns stop at affine merge. Loop filters were disabled in these tests.
- Added three generated cases to the test script. The updated script still needs a release run.

## Stage 3, part 3

- Implemented affine merge and explicit predictors, four- and six-parameter models, fallback and per-sample optical flow (§§8.5.5–6). A 256×192 test reached an invalid block-copy reference in its second coded picture. The decoder had read an IBC bin for a skipped intra-only block where §7.4.12 infers the flag. Fixed it and added the implicit-ibc regression.
- Standalone Rust harness passed 48 VVC tests and all 42 generated sequences (384 pictures). This includes the previous 30, six 17-picture 256×192 sequences and six more disabling one tool at a time. Exact comparisons with ffmpeg 9.1 and embedded MD5, loop filters off.
- python3 tests/vvc/run_tests.py passed all 11 comparisons. cargo clippy --lib still reports five unused fields. Official inter reconstruction with filtering enabled, reference resampling and gradual refresh remain unverified.

## Stage 4, part 1

- Implemented deblocking (§8.8.3) with transform, prediction, motion and virtual boundaries, LADF, the short and long filters and chroma rules. Implemented sample adaptive offset (§8.8.4). Generated Table 43 directly from the recommendation.
- Standalone tests passed 51/51. Six generated sequences with deblocking alone, six with SAO alone and six with both matched ffmpeg 9.1 byte for byte (120 pictures). Added a case from each set to the release script. cargo clippy --lib reported two unused fields.
- Of 63 official inputs previously stopped at deblocking, 60 passed the first-picture probe. All three exceptions were 16b444 wavefront inputs (Iwpp, SPwpp, wpp). Excluding the upper-right CTU during wavefront synchronization (§6.4.4) fixed all three first-picture Y hash mismatches. ffmpeg 9.1 could not decode the 16-bit Iwpp input. This is still first-picture coverage only.

## Stage 4, part 2

- Implemented ALF classification, fixed and signalled banks, clipping, line buffer and virtual boundaries and cross-component filters (§8.8.5). Extracted and transposed the two fixed arrays from (90) and (91). All 53 standalone unit tests and 15 release comparisons in python3 tests/vvc/run_tests.py passed. cargo clippy --lib has two unused fields.
- ACT_A_3 first differed in Cb at (493,27) after filtering. The underlying 64×64 CU at (320,64) used the left-only chroma linear model. Its second 32×32 transform could not see the first. Sharing availability with angular prediction fixed ACT_A_3 (65 pictures), TRANS_A_2 (63), TRANS_D_4 (64) and 16b444errc_B_2 (33). All four match both embedded hashes and the archive MD5, using the documented GBR-to-RGB order for the 16-bit archive.
- Official checks continue. In particular 16b400P16_A_2 differs at coded picture 48, plane Y. GDR recovery, the schedule exceptions and checks across all output pictures remain open.

## Stage 5 — access points and partitioning

- Added unavailable references for initial gradual refresh (§8.3.4), bounded to the recovery interval, and checks on VPS dimensions and field indications. GDR_A_2, B_2, C_2 and D_1 matched their output digests (29, 74, 11 and 29 pictures). D_1 starts at POC 5 and recovers at 26. The 21 suppressed pictures differ from embedded hashes. §7.4.3.8 guarantees identical samples starting at recovery. Ordinary output verifies embedded hashes from recovery onward. Strict --check includes the suppressed pictures and reports the first difference at picture 0. B and C have incomplete hash coverage.
- FIELD_A_4 and FIELD_B_2 matched after interleaving fields in the comparison driver. OLSMultiProfile_A_2 and C_2 matched all 18 base-layer .opl digests. The CCLM fix also resolved both MTS_LFNST streams (475 pictures).
- Four 512×384 four-picture encodes with wavefronts, 2×1 or 2×2 tiles and combined 2×2 tiles and wavefronts matched ffmpeg 9.1 in a standalone driver. Added three to the test script. cargo test --lib vvc:: passed 54 tests and cargo clippy --lib was clean. The stage 1 rejections remain open.

## Stages 6 and 7 — bit depths and chroma, partial conformance

- Added 8-bit cases via libvvenc InternalBitDepth=8 and conformance windows at 194×138 in both 8 and 10 bits. python3 tests/vvc/run_tests.py passed all 21 comparisons against ffmpeg 9.1. Four additional 4-frame testsrc2 encodes (1080p and 2160p at both depths) also matched. The pinned encoder accepts only 4:2:0, 8 or 10 internal bits, and rejected Lossless. Testing other formats using the official corpus.
- The running full comparison has results for 314/444 distinct inputs. 305 match (7,621 output pictures), including 12- and 16-bit formats. STILL_B_1 asks for the first picture in its accompanying text. That complete access unit matches the first-edition YUV MD5 24295aa7c9060124f5bceb6a6694eddd. The later five-picture lists are still rejected at the second header. The CCLM correction resolved 16b444etsrc_A_3 (8/8).
- H.266 §8.8.5.3 (1475–1478) compares full products. A scratch change truncating both products to unsigned 32 bits reproduced the old digests of 16b400P16_A_2 and B_2 (50 pictures each) and the first-picture digests of 16b400P16_{B,C,D}_2, 16b420P16_{B,C}_2, 16b422P16_{B,C,D,E}_2 and 16b444etsrc_A_2. Their _3 first pictures match with the full products. Keep 64-bit products and report the older mismatches. The added 16-bit test catches truncation. 55 standalone module tests passed.

## Stage 8 — malformed input, initial pass

- Ran a deterministic scratch harness with the Annex B reader, Decoder and overflow checks on 20,000 damaged synthetic streams. 139 produced pictures, 41 produced no pictures (rejected by the example), 19,820 returned errors. No panic or timeout. Maximum 0.574 s per input, child peak RSS 9,728 KiB. The four mutation types were changed bytes, deletion or truncation, duplication and exchanged ranges.
- Review found a separate overflow risk with extended precision. The first column of the active 32 rows of DCT64 sums to 2,595. At coefficient 1,048,575 the pre-shift sum is 2,721,052,125. Accumulate in 64 bits in both directions. 56 standalone module tests passed, including the new regression. Another mutation restoring a 32-bit sum failed it.
- Rechecked ACT_B_3 after the CCLM change: 38/38 matched. Additional hostile testing with 104 official seeds and the full sample comparison are ongoing.

## Stage 9 — filter and prediction speed

- Reuse extended samples on each classification block, split independent CTU row bands of SAO and ALF over up to four scoped threads, copy integer phases directly where possible, then process two or four adjacent ALF outputs together. The serial fallback restores the source if a helper cannot start. Entropy decoding, picture dependencies and deblocking remain sequential.
- Wall seconds to raw output in /dev/null, median of three interleaved runs per case on three logical CPUs (other corpus work in the background). Four testsrc2 frames per case, libvvenc faster QP 32, QPA off. Standalone rustc -O with overflow checks, same Annex B code and decoder. Separate raw comparisons matched ffmpeg 9.1 exactly before and after each change.

|Decoder|1080p8|1080p10|2160p8|2160p10|Sum|
|---|---:|---:|---:|---:|---:|
|Before|1.1088|1.0115|3.5687|4.1931|9.8821|
|Shared boundaries, parallel filters and integer motion|0.5415|0.9697|2.2635|2.2743|6.0490|
|Adjacent outputs|0.4723|0.5898|2.0787|2.0437|5.1845|
|Sparse transform loop experiment, discarded|0.5353|0.6237|2.0479|2.0044|5.2113|
|ffmpeg -threads 1|0.1835|0.2747|0.8338|1.1936|2.4856|
|ffmpeg default|0.1604|0.2357|0.6709|0.6351|1.7021|

- Combined median time fell by 47.5%. Still 2.09× the single-thread ffmpeg time and 3.05× the default time. These short runs include startup. The sparse transform variant missed the 5% threshold.
- 59 standalone tests passed. cargo clippy --lib was clean. The test script with the standalone optimized driver matched 22 synthetic streams plus a seek to the repeated SPS before a CRA, comparing the last seven pictures with a full 70-picture decode. RAP_B_1 and RAP_B_2 match 33/33 from their first SPS at offsets 58 and 59. The complete inputs start with an orphan suffix and are rejected as before. A mutation that accepted a partially padded reference escaped the first version of the test. Added an asymmetric case that detects it.

## Verification after optimization

- cargo test passed 688 tests, cargo test --example vvc_decode passed one, cargo clippy was clean. python3 .claude/skills/verify/check.py vvc passed with the pinned ffmpeg 9.1 in 42.1 s.
- Second pre-optimization campaign with 104 small official seeds as well as generated streams (up to 24,000 input bytes per seed before edits): 623 inputs produced pictures, 19,377 were rejected. Maximum 8.292 s, child peak RSS 11,988 KiB. Fresh optimized run on generated seeds: 140 produced pictures, 19,860 rejected, maximum 0.648 s, child peak RSS 9,728 KiB. No panic or timeout in either 20,000-input run. Both treat empty output as an error, as the example does.
- Interim tally: 350/362 distinct streams matched, 11,549 displayed pictures. Of these 362 attempts the optimized driver repeated 216 so far, with identical output lengths, raw digests and exit status, including the same errors. No result claimed yet for the rest.

## Complete first comparison

Compared all 444 distinct bitstreams from 1,112 archives, including the targeted CCLM and GDR reruns. 423 match completely, with 31,623 displayed base-layer pictures. 409 were direct checks, eight used RGB order, two interleaved fields, two matched the later digest for the same bytes and two used the base-layer .opl records. The pull request contains a row for every distinct stream.

Seven syntax rejections and 14 second-edition 16-bit luma hash mismatches remain. These failures are included in the table. At this point 402 of the 444 optimized results are available. They repeat the previous byte counts, digests, status and errors.

## Second-edition 16-bit diagnosis

Extended the stage 7 arithmetic experiment through the last picture of all 14 affected second-edition streams. A temporary build truncating both ALF direction products to unsigned 32 bits matched all 658 displayed pictures in those archives. The decoder with full-width products matched all 658 displayed pictures of the corresponding third-edition tests. This explains the discrepancy without establishing how the older outputs were generated. No such truncation is present in the branch. All 14 older mismatches count as failures.

## Final optimized replay

All 444 distinct streams were replayed with the optimized decoder. For all 444, the output byte count and digest, input and output picture counts, number of embedded hash checks, exit status and any error matched the corrected baseline. This covers 31,689 emitted pictures, including partial output before rejection. The official comparison remains 423 full matches with 31,623 displayed pictures, seven syntax rejections and 14 second-edition hash mismatches. The final table in the pull request uses the optimized results.

## Next

No merge requested. Review the 21 exceptions and base-layer restriction before integration.
