# Independent check of #125

| ITU-T H.263 (01/2005) | Outcome |
| --- | --- |
| §5.1.4.1 | An extended INTRA with UFEP 000 could reuse old format state. Reject before reconstruction. The paired P picture may reuse that state. |
| §5.1.4.2–5 and §5.1.5 onward | Checked update and mode markers, aspect and rounding. The five-picture/five-second update deadline remains unverified. |
| Annex A | Sample comparison below is not an IDCT conformance test. |

Regression failed before and passed after the fix. 13/13 focused Cargo tests passed. Detected all 12 isolated mutations of update requirement and bounds, start code, PTYPE, OPPTYPE and MPPTYPE markers, rounding, PAR range and reduction, width, inheritance and P-picture acceptance.

Seed 125, FFmpeg 9.1, all five standard sizes through 1408×1152, four patterns, random quantizer 2–31, GOP 1–7, 1–4 frames. H.263 baseline uses 8-bit 4:2:0. 120 of 512 byte exact, 392 differed, zero rejected. Peak absolute error 2, worst MSE 0.02257 or less. None exceeded the repository limits of 4 and 0.05. Normative attribution of the small differences remains open.

2048 malformed streams with short header, damaged PSC, bad marker or forbidden format were rejected without output, crash or timeout. Elapsed 81.30 s, peak child RSS 102332 KiB. No separate performance change. No official corpus identified in the Recommendation. Optional modes and exhaustive custom sizes remain out of scope for this sweep. No H.263 writer on this branch.
