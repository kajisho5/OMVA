# h264 progress

## Stage 1 — interlaced decoding and official samples

Source: [ITU-T H.264 (06/2026)](https://www.itu.int/rec/T-REC-H.264-202606-I/en), §§6.4, 7.3–7.4, 8.2–8.7, 9.2–9.3 and Annex A. Added field headers, paired output, reference lists and marking, MBAFF pair order and neighbour conversion, motion and direct prediction including chroma parity, field scans and contexts and deblocking. The example accepts Annex B and writes display-ordered 8-bit 4:2:0. Main-compatible interlaced streams can signal profile 88 with constraint_set1_flag. This does not declare general Extended support.

Scanned all 242 entries (244 bitstreams) in AVCv1, FRExt and Professional_profiles of the [ITU collection](https://www.itu.int/wftp3/av-arch/jvt-site/draft_conformance/). All 85 streams allowing interlacing were tried. 73 matched the ITU raw picture hashes and ffmpeg 9.1. Twelve 10-bit streams returned unsupported_profile before output. No media is included. Initial differences involved repeated CAVLC skip counts, the D neighbour row at a change of parity, constrained intra samples on a mixed left edge, and direct prediction using co-located frame motion in fields. Rechecked after corrections.

96 H.264 unit tests passed. Scratch comparisons with ffmpeg 9.1 matched all 24 x264 combinations of three sources at 176×136, 16 frames, both field orders, both entropy modes and zero or three B frames. Added the eight testsrc2 combinations to tests/h264/run_tests.py.

|Stream|Size|Entropy|Frames checked|Result|
|---|---|---|---:|---|
|CABREF3_Sand_D.264|352×288|CABAC|50|Exact|
|CAFI1_SVA_C.264|720×480|CABAC|33|Exact|
|CAMA1_Sony_C.264|720×480|CABAC|5|Exact|
|CAMA1_TOSHIBA_B.264|352×288|CABAC|90|Exact|
|CAMA3_Sand_E.264|352×288|CABAC|50|Exact|
|CAMACI3_Sony_C.264|192×128|CABAC|17|Exact|
|CAMANL1_TOSHIBA_B.264|352×288|CABAC|90|Exact|
|CAMANL2_TOSHIBA_B.264|352×288|CABAC|90|Exact|
|CAMANL3_Sand_E.264|352×288|CABAC|50|Exact|
|CAMASL3_Sony_B.264|192×128|CABAC|17|Exact|
|CAMP_MOT_MBAFF_L30.264|720×480|CABAC|30|Exact|
|CAMP_MOT_MBAFF_L31.264|720×480|CABAC|30|Exact|
|CANLMA2_Sony_C.264|720×480|CABAC|17|Exact|
|CANLMA3_Sony_C.264|720×480|CABAC|17|Exact|
|CAPA1_TOSHIBA_B.264|352×288|CABAC|90|Exact|
|CAPAMA3_Sand_F.264|352×288|CABAC|50|Exact|
|CVCANLMA2_Sony_C.264|720×480|CAVLC/CABAC|17|Exact|
|CVFI1_SVA_C.264|720×480|CAVLC|7|Exact|
|CVFI1_Sony_D.264|720×480|CAVLC|17|Exact|
|CVFI2_SVA_C.264|720×480|CAVLC|13|Exact|
|CVFI2_Sony_H.264|720×480|CAVLC|17|Exact|
|CVMA1_Sony_D.264|720×480|CAVLC|5|Exact|
|CVMA1_TOSHIBA_B.264|352×288|CAVLC|90|Exact|
|CVMANL1_TOSHIBA_B.264|352×288|CAVLC|90|Exact|
|CVMANL2_TOSHIBA_B.264|352×288|CAVLC|90|Exact|
|CVMAPAQP3_Sony_E.264|720×480|CAVLC|8|Exact|
|CVMAQP2_Sony_G.264|192×128|CAVLC|17|Exact|
|CVMAQP3_Sony_D.264|192×128|CAVLC|17|Exact|
|CVMP_MOT_FLD_L30_B.264|720×480|CAVLC|30|Exact|
|CVMP_MOT_FRM_L31_B.264|720×480|CAVLC|30|Exact|
|CVNLFI1_Sony_C.264|720×480|CAVLC|17|Exact|
|CVNLFI2_Sony_H.264|720×480|CAVLC|17|Exact|
|CVPA1_TOSHIBA_B.264|352×288|CAVLC|90|Exact|
|FI1_Sony_E.264|192×128|CAVLC|17|Exact|
|FREXT01_JVC_D.264|352×288|CABAC|16|Exact|
|FREXT02_JVC_C.264|352×288|CAVLC|16|Exact|
|FRExt2_Panasonic_C.264|352×288|CAVLC|15|Exact|
|FRExt4_Panasonic_B.264|352×288|CABAC|10|Exact|
|HCAFF1_HHI_B.264|352×288|CABAC|10|Exact|
|HCAMFF1_HHI_B.264|352×288|CABAC|10|Exact|
|HCHP3_HHI_A.264|720×576|CABAC|250|Exact|
|HPCAFLNL_BRCM_C.264|352×288|CABAC|300|Exact|
|HPCAFL_BRCM_C.264|352×288|CABAC|300|Exact|
|HPCAMAPALQ_BRCM_B.264|352×288|CABAC|300|Exact|
|HPCVFLNL_BRCM_A.264|352×288|CAVLC|300|Exact|
|HPCVFL_BRCM_A.264|352×288|CAVLC|300|Exact|
|HVLCFI0_Sony_B.264|720×480|CAVLC|19|Exact|
|HVLCMFF0_Sony_B.264|720×480|CAVLC|19|Exact|
|HVLCPFF0_Sony_B.264|720×480|CAVLC|19|Exact|
|Hi422FREXT16_SONY_A.264|1920×1088|CABAC|0|Unsupported 10-bit 4:2:2|
|Hi422FREXT17_SONY_A.264|1920×1088|CABAC|0|Unsupported 10-bit 4:2:2|
|Hi422FREXT18_SONY_A.264|720×480|CABAC|0|Unsupported 10-bit 4:2:2|
|Hi422FREXT19_SONY_A.264|720×480|CABAC|0|Unsupported 10-bit 4:2:2|
|MR6_BT_B.264|192×128|CAVLC|60|Exact|
|MR7_BT_B.264|192×128|CAVLC|60|Exact|
|MR8_BT_B.264|192×128|CAVLC|58|Exact|
|MR9_BT_B.264|192×128|CABAC|58|Exact|
|PPH10I4_Panasonic_A.264|1920×1080|CAVLC|0|Unsupported 10-bit 4:2:0|
|PPH10I5_Panasonic_A.264|1920×1080|CABAC|0|Unsupported 10-bit 4:2:0|
|PPH10I6_Panasonic_A.264|1920×1080|CAVLC|0|Unsupported 10-bit 4:2:0|
|PPH10I7_Panasonic_A.264|1920×1080|CABAC|0|Unsupported 10-bit 4:2:0|
|PPH422I4_Panasonic_A.264|1920×1080|CAVLC|0|Unsupported 10-bit 4:2:2|
|PPH422I5_Panasonic_A.264|1920×1080|CABAC|0|Unsupported 10-bit 4:2:2|
|PPH422I6_Panasonic_A.264|1920×1080|CAVLC|0|Unsupported 10-bit 4:2:2|
|PPH422I7_Panasonic_A.264|1920×1080|CABAC|0|Unsupported 10-bit 4:2:2|
|Sharp_MP_Field_1_B.264|720×480|CAVLC|15|Exact|
|Sharp_MP_Field_2_B.264|720×480|CAVLC|15|Exact|
|Sharp_MP_Field_3_B.264|720×480|CAVLC|15|Exact|
|Sharp_MP_PAFF_1r2.264|720×480|CAVLC|15|Exact|
|Sharp_MP_PAFF_2r.264|720×480|CABAC|15|Exact|
|brcm_freh10.264|352×288|CABAC|100|Exact|
|brcm_freh11.264|352×288|CABAC|100|Exact|
|brcm_freh4.264|352×288|CABAC|100|Exact|
|brcm_freh5.264|352×288|CABAC|100|Exact|
|brcm_freh6.264|352×288|CAVLC|100|Exact|
|cabac_mot_fld0_full.264|720×480|CABAC|30|Exact|
|cabac_mot_mbaff0_full.264|720×480|CABAC|30|Exact|
|cabac_mot_picaff0_full.264|720×480|CABAC|30|Exact|
|cama1_vtc_c.264|720×480|CABAC|4|Exact|
|cama2_vtc_b.264|720×576|CABAC|4|Exact|
|cama3_vtc_b.264|720×576|CABAC|4|Exact|
|cavlc_mot_fld0_full_B.264|720×480|CAVLC|30|Exact|
|cavlc_mot_mbaff0_full_B.264|720×480|CAVLC|30|Exact|
|cavlc_mot_picaff0_full_B.264|720×480|CAVLC|30|Exact|
|freh7_b.264|352×288|CABAC|100|Exact|

## Stage 2 — interlaced row processing

Reuse one field workspace with only the necessary top and left edges, weave each macroblock as it finishes, deblock in pair rows and publish stable rows to worker threads. The next field edge may still alter six frame lines. Correct the FMO unsupported-element diagnostic found during mutation testing.

Rechecked every official stream and the 24 generated clips with the optimized build. Same 73 exact matches and twelve unsupported 10-bit profiles. No progressive regression in the final paired measurements. Timing varied with shared CPU load. A preliminary run measured main at 45.2/142.2 ms and the first interlace build at 49.6/170.6 ms on progressive clips, so small differences are uncertain. In the paired run the MBAFF medians fell by 21% and 46%.

Four 25 fps testsrc2 frames, 4:2:0, x264 with no B frames. Top-field-first MBAFF inputs interleave two 50 fps frames. Median wall time of three runs in milliseconds (after one warm-up) includes CLI startup and raw YUV file output. Columns compare the main baseline and working copies via h264_bundle_decode.rs, then FFmpeg with default and single-thread decoding.

| Clip | old | initial | optimized | ffmpeg | threads1 |
|---|---:|---:|---:|---:|---:|
| 1080p-8 | 44.8 | 40.4 | 41.0 | 73.1 | 71.2 |
| 1080i-8 | rejected | 132.0 | 103.8 | 105.8 | 88.4 |
| 2160p-8 | 239.3 | 181.5 | 157.7 | 227.0 | 255.8 |
| 2160i-8 | rejected | 695.4 | 376.0 | 294.9 | 246.2 |
| 1080p-10 | rejected | rejected | rejected | 96.8 | 86.8 |
| 1080i-10 | rejected | rejected | rejected | 123.3 | 108.7 |
| 2160p-10 | rejected | rejected | rejected | 428.0 | 301.8 |
| 2160i-10 | rejected | rejected | rejected | 655.7 | 1132.9 |

All supported 8-bit outputs match FFmpeg SHA-256. All OMVA builds reject every High 10 sample with unsupported_profile (profile_idc 110) before writing any output. Baseline rejects 8-bit MBAFF with interlaced_not_supported.

## Stage 3 — regression and malformed inputs

cargo test passed 713 tests. cargo clippy, cargo clippy --example h264_interlace_decode, cargo test --example h264_interlace_decode and python3 .claude/skills/verify/check.py h264 passed (109.2 s for the component with ffmpeg 9.1). The 27 temporary faults in the PR all failed their checks.

I generated 10 CAVLC samples with complementary fields in both orders, PAFF, and frame-coded, field-coded or mixed MBAFF pairs. They contain PCM macroblocks and some include skipped predictions. I generated 10 additional CABAC streams with the ffmpeg 9.1 libx264 encoder and synthetic planar ramps, top- and bottom-first coding, and zero to two B frames. Each original seed decoded to the same raw bytes as ffmpeg 9.1. The samples ranged from 16×32 to 64×64 and 296 to 4,668 bytes.

The harness invoked `h264::decode_annex_b` on 20,000 distinct mutations per group. Each group used seeds for a deterministic xorshift generator, 0x55142644 for CAVLC and 0x55142645 for CABAC. Groups each included 2,000 cases of truncation, bit flips, SPS/PPS changes, slice header changes, byte deletion, byte insertion, zero or 255 runs, inserted NAL units, duplicated NAL fragments, and start code corruption. Unchanged cases and repetitions within each group were discarded before counting. Each run used one thread, `rustc -C opt-level=2 -C overflow-checks=yes` and a 600,000 KiB address-space limit.

|Group|Cases|Accepted|Returned errors|Worst individual decode over both runs|
|---|---:|---:|---:|---:|
|CAVLC|20,000|3,827|16,173|10.088 ms|
|CABAC|20,000|1,823|18,177|13.506 ms|

Both complete runs passed with zero panics, hangs, memory failures or cases exceeding 10 seconds. The highest process RSS was 48,616 KiB, including the input deduplication set. Repeating both groups gave the same accepted cases and byte-identical output, 14,266,368 bytes for CAVLC and 15,576,576 bytes for CABAC. Mutated inputs were checked for stability, valid output structure or a descriptive error. Their output was not independently verified for conformance.

The earlier run returned `backend_failure` for 9 CAVLC and 13 CABAC cases containing unsupported slice groups. All 22 now return `unsupported_element`. The final runs recorded no `backend_failure`. The successful output digests and case IDs did not change after the fix.

## Next

Review the 8-bit interlace work and the exclusions in the PR.
