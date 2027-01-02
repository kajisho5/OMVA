# Independent check of #108

| SMPTE RDD 36:2015 | Outcome |
| --- | --- |
| §§5.1 and 6.1.1 Tables 3 and 4 | Reserved aspect and frame-rate codes were accepted. Reject them before slice allocation. All 256 byte values tested, including unspecified zero. |
| §§6.2–6.3 | Checked slice geometry and quantizer limits. Maximum frame allocation not attempted. |
| §7 | Matched native 10-bit raw output. Full IEEE accuracy and nonconstant alpha across all depths remain unverified. |

No official stream set identified with the publication. Seed 108, FFmpeg 9.1 prores_aw and prores_ks, profiles 0–5, random even sizes 18–220 by 16–120, 4:2:2 and 4:4:4. 512 exact, zero wrong or rejected. An initial 12-bit comparison on raw 4:4:4 used mismatched units. Repeated the entire comparison at the raw image2 decoder's 10-bit depth. All 32 selected OMVA frames with randomized quantizers matched FFmpeg. MediaInfo identified a copy-remuxed OMVA frame as ProRes 188×78. This checks metadata only. Second independent sample decoder unavailable.

Truncation, damaged identifier and reserved aspect or rate produced 2048 rejections with zero output bytes, no panic or timeout. The example still creates an empty file on first-frame failure. Harness elapsed 98.13 s and peak child RSS 30132 KiB. No other performance change.

The new test failed on the old reader. Focused Cargo tests passed 16/16 and pinned repository verification passed. Detected 12/12 injected mistakes at the aspect and rate upper bounds (both directions), slice width, quantizer upper bound and slope, alpha length, version limit, version zero constraints, slice table stride and identifier.
