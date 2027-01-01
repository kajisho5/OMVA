# HEVC decoder progress

Branch `codex/hevc-decoder`. Source for the codec is Rec. ITU-T H.265 (01/2026). Keep the standard and all conformance files outside the repository.

## Stage 1 complete

- Annex B and §7.4.2.4.4 access units, base-layer NAL and RBSP syntax, VPS, SPS, PPS, slice headers, short- and long-term reference sets, picture order counts, reference marking and output scheduling (C.5.2).
- A temporary test driver called `access_units`, `Decoder::prepare` and `Buffer::flush` on the ITU conformance streams. All 147 HEVC_v1 output counts matched. There were 9,258 coded pictures, 9,203 scheduled outputs and 6,197 decoded picture hash SEI messages. Counts came from CI ffprobe 9.1 with `-count_frames`, except for TSUNEQBD_A_MAIN10_Technicolor_2 (8, unequal depths) and VPSSPSPPS_A_MainConcept_1 (6, parameter sets in arbitrary order), where the archive descriptions supplied the counts.
- All 49 RExt streams also passed header parsing and scheduling, with 1,034 scheduled outputs. Their counts have not been independently verified.
- The unit tests exercise POC wrap, predicted reference sets, bumping, access unit boundaries, suffix hash parsing, and CRA after EOS. EOS leaves pending outputs in the buffer until the next IRAP or the final flush.
- No pixel comparisons yet. A picture passed to the public decoder returns an unsupported error until reconstruction is available. No synthetic planes are returned.

## Stage 2 complete

- CABAC, coding and transform trees, intra prediction, inverse quantization and transform, scaling lists, transform skip, lossless coding, PCM, QP changes and sign hiding. The example checks Annex D hashes on uncropped planes and writes cropped pictures in display order.
- Unfiltered intra tests matched the CI ffmpeg 9.1 output byte for byte in 42 exploratory encodes. The repeatable test covers 21 two-picture encodes including lossless, scaling lists, 8 and 10 bits, three chroma formats and monochrome. It also derives a CRC independently and tests failure in a particular plane. In the multi-row CRC example x265 signalled only the last CTU row's chroma CRCs.
- Archive MD5 matches for ipcm_A_NEC_3, ipcm_B_NEC_3, ipcm_E_NEC_2, IPCM_A_RExt_NEC_2 and IPCM_B_RExt_NEC. The other streams require later stages, including filters on PCM C and D.
- Eleven HEVC unit tests pass. Seven temporary faults in CABAC decision and initialization, inverse transform indexing, angular direction, MD5 padding, sign hiding and QP averaging were all detected.

## Stage 3 implemented

- Uncropped reference storage, list construction and modification, long-term selection, merge and AMVP, spatial and temporal candidates, interpolation, explicit weighting and inter residuals. The 16x16 collocated grid survives display and cropping.
- Fourteen unit tests and 27 generated cases pass, including P and B pictures, lossless and asymmetric partitions. Four more temporary errors in a luma tap, temporal scaling sign, collocated list and B0 availability all failed the 128x96 B-picture hash test. The first failing pictures were 1, 2, 3 and 2 respectively.
- cip_B_NEC_3 matches the archive MD5. RAP_B_Bossen_2 reaches picture 25, which needs filtering. Full long-term stream coverage awaits filters.
- One exploratory 64x64 testsrc2 encode (12 pictures, bframes=0, ref=1, no-temporal-mvp=1, no filters or wavefronts) has a Y hash discrepancy at picture 10. After removing suffix SEI for diagnosis, all 73,728 bytes match CI ffmpeg. The Y MD5 from both decodes is 3d2583eee2a373f82b80b879e61eeea0, the stream says b1d1de0e16dcd7ef9bd9175a2b99bfb3. The discrepancy disappears with no-early-skip=1. Cause unconfirmed. Hash checking continues to reject the original stream.

## Stage 4 implemented

- Vertical and horizontal deblocking, boundary strengths, weak and strong filtering, SAO syntax, merge, edge and band offsets. The per-CTU settings include both boundary flags. Stage 5 must supply actual slice and tile addresses before their effects can be verified.
- All 25 exploratory encodes matched the decoded picture hashes and CI ffmpeg output. Fifteen unit tests passed. The tests caught an inverted third SAO sign, a halved beta threshold and a reversed chroma difference in picture 0.
- The focused run matched 21 archive MD5s including PCM C and D, DBLK_A_MAIN10, SAO A/C/D/E/F/G, all four WP streams, LTRPSPS_A, RAP_B and TSUNEQBD_A. DBLK A/B/C/D/E/F/G (8-bit), SAO B/H, SAODBLK A/B and RExt SAO A still need partitions or range extensions.

## Stage 5 complete

- Tile scan, independent and dependent segments, entry points including emulation prevention bytes, CABAC and QP state at row, tile and slice boundaries, prediction availability and loop filtering across boundaries.
- All 47 HEVC_v1 streams previously waiting for partitions match their archive MD5s. This includes the 11 remaining HEVC_v1 DBLK, SAO and SAODBLK cases. Seven RExt wavefront and tile cases match too.
- Tested starting at all ten CRA and BLA locations in NUT_A_ericsson_5 and RAP A/B with parameter sets supplied. Output was byte-identical to ffmpeg, including omission of undecodable RASL pictures.
- Seventeen unit tests and 36 generated cases passed. Twelve exploratory wavefront encodes also matched. Saving the first CTU instead of the second, dropping saved contexts or resetting QP to zero all failed on the first picture of the 386x258 wavefront test.

## Stage 6 complete

- All 147 HEVC_v1 streams matched the supplied MD5s in one run of the release example. The checks covered all 9,203 display-order outputs. No fallback to SEI in place of an archive checksum was needed.
- Bit depth is selected separately for each component in prediction, transforms, quantization, filters, hash verification and output. TSUNEQBD_A_MAIN10_Technicolor_2 matches the archive for all eight pictures with 10-bit luma and 9-bit chroma.
- Eighteen HEVC unit tests passed. The new checksum test covers 10/8 and 8/10 using known constant planes. Using the luma byte count for both planes failed this test.
- In RExt, 34 archive MD5s match. The remaining 15 streams reach the unsupported separate-plane or cross-component prediction check.

## Stage 7 complete

- Cross-component prediction uses the signed residual before luma reconstruction and accounts for both bit depths. The range tools also include explicit and implicit RDPCM, extended precision, Rice adaptation, CABAC bypass alignment, transform skip rotation and context selection.
- All 49 RExt streams match. For 47 the output MD5 matches the archive directly. Bitdepth A and B have 12/8 and 8/12 bits. All 16 pictures in each pass their SEI checks. Zero-extending only the 8-bit samples to 16 bits for comparison reproduces the two archive MD5s. The example retains one byte per 8-bit sample.
- QMATRIX_A_RExt_Sony_1 first differed on picture 0 Y at (139,0). Equation 8-298 rotates after scaling. The regression test with a nonuniform 4x4 matrix fails with the old order. The corrected output matches the archive. Changing the shift in equation 8-324 also fails the signed precision test.
- Twenty unit tests, clippy for the example and 39 generated cases passed, including monochrome, 4:2:2 and 4:4:4 at 12 bits. Separate colour planes are outside the A.3.5 profiles and are unsupported.

## Stage 8 complete

- Added the level constraints for DPB capacity, slice counts and tile grids, checked entry points and reference counts, and checked CABAC trailing bits, alignment and padding. The example publishes the output only after successful decoding and reports structured errors.
- The generated suite now mutates four locally encoded streams, producing 5,000 distinct examples each of byte corruption, deletion, repetition and exchange. Each is run separately with a ten-second timeout. All 20,000 ended with nonempty output or a structured error without an output file.
- Removing the first P reference after an IDR reported the missing POC. A missing PPS, a truncated slice and data after CABAC termination were rejected. Using the wrong comparison at the quarter-size DPB boundary or ignoring nonzero CABAC padding failed the respective unit tests.
- The Linux check.py hevc run took 103.1 seconds, including the damage campaign and all 39 generated encodes. Clippy passed for the package and the example.
- The full cargo test run passed 586 tests including 22 HEVC tests. With the added checks, all 147 HEVC_v1 and all 49 RExt results still agree with the stage 6 and 7 checks. A repeat of the damage campaign with Linux wait4 gave 13 nonempty outputs, 19,987 errors, a maximum of 0.120 seconds per process and peak child RSS of 15,488 KiB including process overhead. These measurements cover those four seeds.
- Results through this stage are in [PR 96](https://github.com/kajisho5/OMVA/pull/96). No macOS or Windows runs or exhaustive conformance claims.

## Stage 9 complete

- The speed branch `codex/hevc-decoder-speed` starts at 6dc2d36 on `codex/hevc-decoder`. Whole-sample inter prediction copies or averages contiguous rows. Single-segment pictures can run tile or wavefront jobs. Annex B decoding shares the available threads between independent pictures and their entry points.
- Linux x86-64, four-CPU quota, CI ffmpeg 9.1. Median elapsed seconds of three runs including raw output to tmpfs, 12 pictures of x265 testsrc2 per input. Every timed output matched the single-thread ffmpeg MD5.

| Input | ffmpeg -threads 1 | ffmpeg default | Stage 8 | + whole samples | + wavefronts and tiles | + picture batches |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1080p 8-bit | 0.0993 | 0.0822 | 0.9106 | 0.8275 | 0.8280 | 0.5771 |
| 1080p 10-bit | 0.1472 | 0.1091 | 1.1244 | 0.8168 | 1.0937 | 0.5787 |
| 2160p 8-bit | 0.3185 | 0.2782 | 3.5673 | 3.7819 | 2.9171 | 2.2018 |
| 2160p 10-bit | 0.7289 | 0.5128 | 4.2502 | 3.7192 | 2.8674 | 2.2934 |

- The sum of the four medians fell by 7.2%, 15.7% and 26.7% in succession, from 9.8525 to 5.6510 seconds overall. Individual times varied on the shared host and some intermediate medians rose. The timing inputs used wavefronts. Tile-only speed was not measured separately.
- The 386x258 wavefront test detected three temporary faults. Saving contexts after the first CTU broke picture 0. Rounding the two-list average down changed picture 2 Y. Reversing the dependency check left picture 1 without its reference. A separate trial with 96 mutations of this stream on one, two and four CPUs gave the same result codes for each input.
- Repeated all 196 ITU decodes. The 147 HEVC_v1 and 49 RExt results match stage 8, including the two mixed-depth outputs. All 586 Rust tests passed, including 22 HEVC tests. Clippy passed for the package and example.
- The HEVC component passed in 59.3 seconds on its own, including 20,000 damaged inputs and 39 generated encodes. It took 161.2 seconds while the Rust suite and ITU checks ran concurrently.

## Next

All nine stages are ready for review. Review PR 96 against main and the speed changes against `codex/hevc-decoder` separately. Neither branch has been merged.
