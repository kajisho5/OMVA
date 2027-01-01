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

## Stage 4 — encoding

The encoder writes version 0 or 1, full frames or paired fields, uniform quantization weights, adaptive signed DC and AC codes, and optional 8- or 16-bit alpha. Fixed index 1..224. The example takes WIDTH HEIGHT DEPTH CHROMA ALPHA INTERLACE Q in.yuv out.prores, where DEPTH is 8, 10 or 12, CHROMA 2 or 3, ALPHA 0, 8 or 16, INTERLACE 0, 1 or 2. The planes share one input depth. Alpha is rescaled to the requested coded depth.

13 unit tests passed. ffmpeg 9.1 image2 with the prores decoder selects 10-bit output for raw frames, including 4:4:4. At that output depth all color samples matched OMVA on 36 random 160x64 encodes at indices 1, 8, 224 (all three field modes, 4:2:2 or 4:4:4, including alpha) and 21 odd-sized 65x51 encodes at index 3. The 16-bit alpha planes generated from 10-bit inputs also matched. The initial 12-bit assumption for raw 4:4:4 was incorrect. MOV-tagged prores_ks 4:4:4 decodes at 12 bits.

Known differences: for nonconstant alpha coded at 8 bits, and for 16-bit alpha from 12-bit inputs, some alpha samples differ by one at 10-bit output. §7.5.2 requires nearest scaling over the full range. For example, 8-bit alpha 55 becomes round(55 × 1023 / 255) = 221, compared with 220 from ffmpeg. Kept the specified conversion, with a test over every 8-bit value.

## Stage 5 — integration and hostile data

The integration test logic against standalone binaries matched all 40 frames produced by ffmpeg and 45 by OMVA, including odd dimensions, both field orders, nonconstant 16-bit alpha from 10-bit samples and binary 8-bit alpha. The all-level alpha conversion test uses the equation in the text. Fourteen Rust tests passed.

An overflow-checked harness tried 20,000 byte or header mutations across 18 generated streams (flips, swaps, repetitions, deletions, overwritten ranges, changed sizes). It returned 3,102 pictures and 16,898 errors, maximum 29.80 ms. A second 20,000 trials changed encoder dimensions, format, sample values and buffer lengths, with 1,852 outputs and 18,148 errors, maximum 22.73 ms. No panic or timeout. Peak child RSS 8,448 KiB.

All 24 temporary faults were detected. Removing the version-zero restriction was initially missed because a second error in the same input caused a later rejection. A new test changes only the version of a valid 4:4:4 picture and failed on replanting.

## Next

Benchmark bit-identical shortcuts and parallelism, compare encoding at similar PSNR and run repository checks.
