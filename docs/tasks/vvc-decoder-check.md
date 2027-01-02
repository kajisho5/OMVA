# Independent check of #103

| ITU-T H.266 (01/2026) | Outcome |
| --- | --- |
| §7.4.2.4.3 | Enforce AUD first, OPI first or immediately after AUD, EOB last. Check retained NAL units before parameter handling and layer filtering. |
| §§7.4.2.2, 7.4.3.10 | Continue discarding reserved units and ignoring reserved aud_pic_type. Exhaustive temporal ID relationships remain unchecked. |
| Annex B | Original --check reported verified hashes for two pictures after duplicating the first delimiter. Regression failed before the fix. |

Seed 103, 512 FFmpeg 9.1 libvvenc streams, 8/10-bit 4:2:0, 128–192 wide, 128–160 high, 1–2 frames, random QP 17–47 and four patterns. All 512 decoded byte exactly against the independent FFmpeg decoder with embedded hash checks. Zero wrong or rejected. Duplicate AUD, forbidden bit, zero temporal ID plus one, and damaged hash produced 2048 rejections without panic or timeout. Decode harness 30.66 s excluding generation waits, peak child RSS 10284 KiB. The new order check uses one optional byte of state and no allocation. No writer here. Maximum resolution and enhancement layers were not tested in this sweep.

Focused Cargo tests passed 62/62. The isolated order matrix detected all 12 injected changes to type numbers, predecessor conditions, endpoint and uniqueness checks.

## ITU exchange replay

All 1,112 archives from VVC/FDIS_r1, VVC2ndEd/FDIS and VVC3rdEd/DIS yielded 444 distinct bitstreams after byte-content deduplication. Ran the original decoder on each, with 128,330,975,232 output bytes including partial output before failures. Independently replayed the added NAL order check on all 444 with no new rejection. This is not a second complete decode of all 444 on the patched binary.

| Evidence | Distinct streams |
| --- | ---: |
| Whole output digest matched a distributed YUV digest for identical input | 407 |
| GBR plane digests and prescribed RGB output order matched on rerun | 8 |
| FIELD_A_4 and FIELD_B_2 matched after interleaving field rows | 2 |
| OLSMultiProfile_A_2 and C_2 matched every base-layer plane in the output picture list | 2 |
| SPATSCAL444_A_2 / A_3 and SPATSCAL_A_3 / A_4 verified eight pictures each via embedded hashes only. External lists cover layer 50 | 4 |
| Syntax or access point rejection | 7 |
| Decoded picture hash rejection | 14 |

Thus 419 external comparisons passed, four more passed the embedded checks only, zero remaining accepted mismatches in the comparisons made and 21 refusals. The 16 special comparisons were rerun on the changed binary. No enhancement-layer conformance claim.

Syntax refusals include LTRP_A_3 and RPL_A_2 (temporal ID), RAP_B_1 and RAP_B_2 (leading suffix), STILL_B_1 (access point flags), VPS_C_2 and VPS_C_3 (empty output layer set). Second-edition hash refusals include 16b400P16 A–E, 16b420P16 B–E, 16b422P16 B–E and 16b444etsrc_A_2. Their causes remain unresolved. Retained the checks rather than accepting unverifiable frames.
