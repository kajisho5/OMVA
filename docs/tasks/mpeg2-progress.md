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

## Stage 6 — speed and size

Release builds with overflow checks. Median wall seconds of three runs including file I/O on a shared four-CPU quota. Each case uses six testsrc2 pictures at 25 Hz. Encode intra at q=4. Decode ffmpeg 9.1 q=4 with two B pictures allowed. No 2160p or 10-bit in this edition. Pairs are encode / decode.

|Size, chroma|Initial|Short coefficient prefixes, symmetric forward transform and byte writer|Parallel encoding by row groups, constant block decoding|ffmpeg -threads 1|ffmpeg default|
|---|---|---|---|---|---|
|720×576 420|.1127 / .1177|.0351 / .0278|.0349 / .0297|.0282 / .0298|.0323 / .0291|
|720×576 422|.1054 / .0892|.0937 / .0542|.0343 / .0338|.0334 / .0501|.0459 / .0376|
|1920×1080 420|.3507 / .2353|.1477 / .1365|.1236 / .1181|.0625 / .0576|.1013 / .0635|
|1920×1080 422|.4785 / .2934|.1755 / .2274|.1950 / .1827|.0753 / .0855|.1207 / .0808|

Summed encode times 1.0473 → 0.4520 → 0.3878 s, decode 0.7356 → 0.4459 → 0.3643 s. At 1080p both remain slower than ffmpeg. Dropped another inverse transform and DC lookup experiment (decode 0.4851 s). One preliminary comparison shared output paths between two concurrent runs and failed. Repeated serially with distinct encoded files and checked every case. Identical bitstreams across builds, all external and self-encoded pictures match ffmpeg. Repeated the 192-frame integration comparison and both mutation runs. Same counts, maxima 26.833 / 23.436 ms, peak RSS 8,448 KiB.

All-sample PSNR, linear interpolation of ffmpeg intra q=3 and 4 at OMVA q=4 quality, in the same order. Time is a separate three-run median at each endpoint, interpolated. Quality here measures waveform error only.

|dB|OMVA bytes|ffmpeg estimated bytes|Excess|ffmpeg estimated s|
|---|---|---|---|---|
|45.00|193307|190941|1.24%|.0408|
|46.14|232461|229184|1.43%|.0386|
|46.75|604124|592299|2.00%|.1043|
|48.18|691553|681098|1.53%|.1064|

## Repository checks

`cargo test` passed 672 tests. Both example targets compiled under `cargo test --example mpeg2_decode --example mpeg2_encode` (zero example tests). `cargo clippy` and the example checks were clean. `python3 .claude/skills/verify/check.py mpeg2` passed in 13.0 s with ffmpeg 9.1.

## Next

Review the scope and conformance limits noted above. No merge requested.
