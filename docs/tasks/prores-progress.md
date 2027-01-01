# ProRes progress

## Stage 1 — sizes and layout

Started from main 2f082a9. Source: Apple's [ProRes Bitstream Syntax and Decoding Process, SMPTE RDD 36:2015](https://pub.smpte.org/doc/rdd36/20151026-pub/rdd36-2015.pdf), §§5–6. The publication archive lists a PDF and an attachment containing a reference implementation. No implementation source was opened. No official bitstreams were listed there.

The Rust inspector checks the identifier, version, format, quantization matrices, declared boundaries, variable slice widths, field order, component extents and frame stuffing. The deprecated slice count is ignored. Output dimensions are limited to 8192x4320.

Three unit tests passed. A scratch driver inspected all 32 frames from 16 generated ffmpeg 9.1 streams (prores_ks and prores_aw, profiles 0–5, plus 8- and 16-bit alpha from prores_ks profiles 4 and 5, 338x82). No pixel test at this stage.

## Stage 2 — coefficients, scan order and alpha

Implemented §§5.3 and 7.1–2 with adaptive Golomb combination codes, DC sign prediction, AC runs, inverse scan tables extracted by script from Figures 4–5, and both alpha depths. Six Rust tests passed including VLC transitions, 31-bit padding and rejection of a 2,048-sample run in a 256-sample slice.

A scratch reader consumed all components of the 12 streams without alpha at 338x82 and all six additional prores_ks streams at 338x80. Four prores_ks streams with alpha at 338x82 failed on the last macroblock row. §5.3 requires 2 rows there, but the first such slice with eight macroblocks specifies a run of 2,048 samples (8-bit alpha data 80 03 ff 80), exceeding the 256 present. The decoder rejects the excess. No permission to treat out-of-range alpha runs as padding.

## Stage 3 — reconstructed pictures and transform accuracy

The example accepts DEPTH input.prores output.yuv for concatenated frames. The decoder supports both field orders, 4:2:2 and 4:4:4, standard video clamping, and 8-, 10- or 12-bit output. The first separable f64 IDCT differed by up to one sample from ffmpeg. From §7.4 we evaluated fixed-point cosine bases, adjacent integer roundings, row precision and DC offset placement against generated images. The selected 14- and 15-fractional-bit bases reproduce the native 10- and 12-bit results below. A 24-bit coefficient magnitude limit keeps both passes within i64.

All nine standalone tests passed. Tested all 64 single frequencies. Applied Annex A's five precision limits to 10,000 blocks per range and sign (60,000 total), using the 32-bit generator in [ITU-T H.261 Annex A](https://www.itu.int/rec/T-REC-H.261-199303-I/en) and a double precision orthogonal transform. Both integer bases passed. The IEEE 1180 appendix was not independently obtained.

Every decoded byte matched ffmpeg 9.1 for the 18 progressive streams accepted in stage 2 plus four top-field-first prores_ks streams at 338x96 (4:2:2, 4:4:4 without alpha, 8-bit and 16-bit alpha), 44 pictures in total. These alpha planes were opaque. The four malformed short-row streams remain rejected.

## Next

Implement encoding, compare through both decoders, then test hostile data and measure speed.
