# Independent check of #103

| ITU-T H.266 (01/2026) | Outcome |
| --- | --- |
| §7.4.2.4.3 | Enforce AUD first, OPI first or immediately after AUD, EOB last. Check retained NAL units before parameter handling and layer filtering. |
| §§7.4.2.2, 7.4.3.10 | Continue discarding reserved units and ignoring reserved aud_pic_type. Exhaustive temporal ID relationships remain unchecked. |
| Annex B | Original --check reported verified hashes for two pictures after duplicating the first delimiter. Regression failed before the fix. |

Seed 103, 512 FFmpeg 9.1 libvvenc streams, 8/10-bit 4:2:0, 128–192 wide, 128–160 high, 1–2 frames, random QP 17–47 and four patterns. All 512 decoded byte exactly against the independent FFmpeg decoder with embedded hash checks. Zero wrong or rejected. Duplicate AUD, forbidden bit, zero temporal ID plus one, and damaged hash produced 2048 rejections without panic or timeout. Decode harness 30.66 s excluding generation waits, peak child RSS 10284 KiB. The new order check uses one optional byte of state and no allocation. No writer here. Maximum resolution and enhancement layers were not tested in this sweep.

Focused Cargo tests passed 62/62. The isolated order matrix detected all 12 injected changes to type numbers, predecessor conditions, endpoint and uniqueness checks.

The ITU exchange replay of VVC/FDIS_r1, VVC2ndEd/FDIS and VVC3rdEd/DIS is running separately on the original revision. Official results pending. No conformance claim.
