# ProRes progress

## Stage 1 — sizes and layout

Started from main 2f082a9. Source: Apple's [ProRes Bitstream Syntax and Decoding Process, SMPTE RDD 36:2015](https://pub.smpte.org/doc/rdd36/20151026-pub/rdd36-2015.pdf), §§5–6. The publication archive lists a PDF and an attachment containing a reference implementation. No implementation source was opened. No official bitstreams were listed there.

The Rust inspector checks the identifier, version, format, quantization matrices, declared boundaries, variable slice widths, field order, component extents and frame stuffing. The deprecated slice count is ignored. Output dimensions are limited to 8192x4320.

Three unit tests passed. A scratch driver inspected all 32 frames from 16 generated ffmpeg 9.1 streams (prores_ks and prores_aw, profiles 0–5, plus 8- and 16-bit alpha from prores_ks profiles 4 and 5, 338x82). No pixel test at this stage.

## Next

Read the variable-length coefficients, inverse scans and alpha, then reconstruct samples.
