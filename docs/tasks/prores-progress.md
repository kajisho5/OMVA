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

## Stage 6 — speed and matched quality

Measured wall seconds including file I/O, median of three runs per configuration, four 4:2:2 testsrc2 pictures at 24 fps per clip, shared four-core host. 8 and 10 denote source depth, with 10-bit reconstruction. Baseline and flat-block shortcuts were interleaved first. Repeated flat vs up to four scoped workers on disjoint groups of macroblock rows. All variants gave identical streams and identical decoded planes at Q8. Repeated with a 163x533 random picture at all field orders. Decoder benchmark used raw frames, ffmpeg image2 and the prores decoder. Encoder comparison used prores_ks -q:v 4 -quant_mat default. Both ffmpeg operations used -threads 1 and default threads separately.

|Operation|1080p 8|1080p 10|2160p 8|2160p 10|Sum|
|---|---:|---:|---:|---:|---:|
|Decode baseline|0.6161|0.9581|2.3454|2.2021|6.1217|
|Flat|0.2198|0.2379|0.7090|0.7014|1.8681|
|Flat repeat|0.2487|0.4826|1.5885|1.1092|3.4290|
|Parallel|0.1944|0.2795|1.0540|0.4744|2.0023|
|ffmpeg single|0.2420|0.2208|1.3449|0.5988|2.4065|
|ffmpeg default|0.1907|0.1670|0.4403|0.7459|1.5439|
|Encode baseline Q8|0.9067|0.6917|2.8017|2.5896|6.9897|
|Flat|0.2766|0.2741|1.0668|0.9539|2.5714|
|Flat repeat|0.2185|0.5066|1.2446|0.8370|2.8067|
|Parallel Q8|0.3372|0.2467|0.7124|0.9656|2.2619|
|Parallel Q7|0.2332|0.2009|1.0571|0.9948|2.4860|
|ffmpeg single|0.3380|0.3199|1.0461|0.8278|2.5318|
|ffmpeg default|0.3140|0.2909|0.7256|1.1631|2.4936|

Flat blocks reduced the paired sums by 69.5% decoding and 63.2% encoding. Parallelism reduced them by 41.6% and 19.4%. Parallel encoding slowed 1080p 8 and 2160p 10 vs the flat repeat. Final decoding took 30% longer in aggregate than default ffmpeg. Q7 encoding at 2160p 8 also lost to default. There is substantial scheduling noise between runs.

All colors compared at 10 bits with PSNR over all samples at peak 1023. Both decoders reproduced identical planes from each measured stream. With both indices initially set to 4 the Rust output had about 5 dB higher PSNR and used more bytes. The table brackets ffmpeg quality with two measured Rust indices. The last column is an estimate by linear interpolation between them at ffmpeg PSNR, not a measured file size.

|Source|Q7 dB / bytes|Q8 dB / bytes|ffmpeg dB / bytes|Estimated Rust bytes|
|---|---:|---:|---:|---:|
|1080p 8|65.9763 / 1084618|64.8502 / 1046693|65.3738 / 1199555|1064327|
|1080p 10|66.0027 / 1081611|64.8716 / 1043890|65.3690 / 1196357|1060478|
|2160p 8|66.6003 / 3676098|65.4718 / 3544759|66.0000 / 4076307|3606233|
|2160p 10|66.6149 / 3666405|65.4832 / 3535648|65.9791 / 4065099|3592944|

Estimated sizes were 11.3–11.6% smaller on these signals. All 15 Rust tests and 85 integration pictures passed. The repeated 20,000 trials in each direction had identical counts to stage 5 and no panics or timeouts (maxima 32.23 and 28.05 ms, 8,448 KiB peak child RSS).

## Repository checks

cargo test passed 657 tests. Both example test targets built (zero example-local tests). cargo clippy and clippy for both examples completed without warnings. python3 .claude/skills/verify/check.py prores passed with ffmpeg 9.1 (22.8 s).

## Next

No merge requested. The alpha interoperability and conformance limitations above remain.
