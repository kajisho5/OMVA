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

## Recheck of #187 against ITU-T H.266 (01/2026)

444 byte-distinct streams across the 1,112 ITU exchange archives. **423 externally matched outputs, 0 differing accepted outputs, 21 refusals**. Retained the 419 external comparisons from #187. The four missing external comparisons are now byte-exact. Reran those four and all 21 refusals on this release binary. The 419 unchanged successful paths were not fully decoded again. This patch changes diagnostics and assertions, with no relaxation of decoding or verification.

For SPATSCAL444_A_2, SPATSCAL444_A_3, SPATSCAL_A_3 and SPATSCAL_A_4 the published lists describe layer 50. Passed each original stream to OMVA and extracted the layer-0 NAL units into Annex B for FFmpeg 9.1's independent native VVC decoder. Compared raw output bytes directly. Eight displayed pictures and embedded verifications each, 1,216,512 bytes each for 444 and 608,256 each for 420. FFmpeg did not support the intact multilayer inputs. No comparison for enhancement output.

### Retained refusals

| Inputs | Count | Evidence |
| --- | ---: | --- |
| LTRP_A_3 and RPL_A_2 | 2 | §7.4.3.4. SPS maximum sublayer ID 0, actual TemporalId 1 at AU 21 and 7 respectively. |
| RAP_B_1 and RAP_B_2 | 2 | §7.4.2.4.4. First NAL is type 24 (suffix SEI), before any VCL unit. Cannot assign that hash to a later picture. |
| STILL_B_1 | 1 | §7.4.3.8. POC LSB 4 signals a GDR picture in a type 1 TRAIL slice. The earlier single-picture comparison cannot validate this entire stream. |
| VPS_C_2 and VPS_C_3 | 2 | §§7.3.2.3 and 7.4.3.3. Two layers, explicit mode 2, three output sets. The two transmitted masks are 11 and 00. OLS index 2 has zero outputs, violating the minimum of one. |
| 16b400P16 A–E, 16b420P16 B–E, 16b422P16 B–E and 16b444etsrc A, suffix _2 | 14 | Second-edition 16-bit Y hashes disagree. First failures at coded picture 48 for 400 A, 2 for 400 E and 420 D, 1 for 420 E, 0 for the other ten. |

§8.8.5.3 equations (1475)–(1478) compare the full products d1 × hv0 and hv1 × d0. With products of 9,000,000,000 and 3,000,000,000 truncation reverses the comparison. Kept wide products and mandatory picture verification. Errors now include the observed and required values, plane, depth or offending field. Some failures occur after earlier pictures have been emitted. The release decoder still returns failure in those cases.

### Checks

- cargo test --lib vvc:: passed 64/64. cargo clippy --lib, cargo build --release --example vvc_decode and python3 .claude/skills/verify/check.py vvc passed.
- Seed 103 retained corpus of 512 libvvenc inputs. All matched FFmpeg byte for byte. Duplicate delimiters, forbidden bits, zero temporal ID plus one and damaged hashes produced 2048 rejections without crash or timeout.
- All seven mutants were detected, covering truncated classification products, empty OLS, leading suffix, digest comparison, component count, CRC width and delimiter order.
- In a disposable diagnostic build only, truncating both directional products to 32 bits reproduced the published whole-output digest and passed the embedded checks on all 14 older files. This isolates an arithmetic difference without assuming how the original lists were produced. This nonstandard behaviour is excluded from the patch.
