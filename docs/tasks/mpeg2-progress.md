# MPEG-2 video progress

## Stage 1 — elementary stream syntax

Started at main 60d1061. Source: [ITU-T H.262 (02/2000)](https://www.itu.int/rec/dologin_pub.asp?lang=e&id=T-REC-H.262-200002-S!!PDF-E&type=items), clauses 6–8 and Annex B. The 2012 publication requires a TIES login. The public 2000 text includes syntax, decoding and VLC tables. The ITU video-site h262 directory lists documents only. No official bitstreams obtained there. No external implementation source consulted.

Start codes, sequence and picture syntax, matrix loading, level dimension limits, scans. Three unit tests passed. Parsed sequence headers and counted 96 pictures in eight generated ffmpeg 9.1 streams, 174×98, 4:2:0 and 4:2:2 with and without B pictures and alternate scan. No pixel comparison yet. Table 8-11 limits High level to 1920×1088 and the samples are 8-bit, so 4K and 10-bit timings would be outside this specification.

## Stage 2 — block syntax and transform

Extracted the scan orders and Annex B codebooks from the official text. Added I/P/B macroblock type, address, motion, pattern and coefficient VLCs, signed DC prediction, first-coefficient and escape handling, inverse scan, quantization and parity correction. A separable fixed-point IDCT is derived from the Annex A cosine matrix. Six unit tests passed, including every VLC entry and all 4,096 Annex A item 4 blocks against the analytic reference with at most one count of error. This does not verify the separate IEEE 1180 criteria.

## Stage 3 — decoding

Slice addressing, motion prediction and half-pel interpolation, skipped blocks, interlaced DCT, field and dual-prime paths, I/P/B references and reordered output with an elementary stream example. Eight unit tests passed. Compared the same eight generated streams against ffmpeg 9.1, including nonlinear quantization, alternate intra VLCs and scan order. All 96 frames matched byte for byte. The initial IDCT differed by up to two sample levels after prediction. Comparing adjacent Q14 representations of the Annex A basis on generated pictures selected 16383 at unit magnitude and a half-step in the column DC input. The 4,096-block precision test still passes. No external field-picture or dual-prime corpus tested. Scalable coding and 4:4:4 are outside this implementation.

## Stage 4 — encoding

Added a 25 fps progressive intra encoder for planar 8-bit 4:2:0 (Main at High level) and 4:2:2 (4:2:2 at High level). One slice per row, fixed linear scale code, default matrices, differential DC and Table B.14 with escapes. Reject frames over a conservative per-picture rate budget. No inter coding, adaptive rate control or full VBV simulation. Added checks on picture flags and unused motion directions.

Twelve unit tests passed including paired fields, constant source planes and partial frame rejection. The integration script with standalone release builds compared 96 generated external frames and 96 OMVA frames byte for byte with ffmpeg 9.1 (linear scale codes 1, 4, 9, 31 for OMVA). Both decoders matched on all 192 pictures. This is lossy coding.

## Stage 5 — hostile input and test sensitivity

A separate optimized build with overflow checks exercised 20,000 altered four-picture streams (48×34, 4:2:0/4:2:2, B pictures and both scan orders) and 20,000 altered 32×32 planar inputs. Deterministic bit flips, deletions, duplications and swaps. Decoder 3,094 successes and 16,906 errors, encoder 9,914 successes with successful reconstruction and 10,086 errors. No panic or timeout. Maximum 19.294 and 18.726 ms respectively. Peak child RSS 8,448 KiB. A successful parse does not detect every change to unprotected data.

The first unit test run detected 26/28 independent temporary edits. Added a 721-pixel Main level boundary and an inter block followed by intra with known zero DC differences. Both remaining changes failed on re-test. All 13 unmodified tests passed.

## Next

Time both directions and compare size at comparable distortion.
