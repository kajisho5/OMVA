# h263 progress

## Stage 1 — ITU-T H.263 (01/2005)

Implement picture and GOB syntax, the five standard geometries, basic extended PTYPE with custom size and clock, macroblock and coefficient VLCs, dequantization, inverse DCT, motion vector prediction and half-sample compensation. The example writes YUV420p. Unsupported optional tools fail explicitly.

The generated script passed 15 FFmpeg 9.1 comparisons and rejected a truncated picture. A separate 40 clips across standard formats showed 96,706 differing bytes out of 71,495,424, peak 2. Nine constructed GOB and end-marker examples matched expected samples. An Annex A check with 60,000 blocks had peak error 1, worst per-pixel MSE 0.0002 and overall MSE 0.0000140625.

## Next

Optimize, measure and run hostile-input and repository checks.
