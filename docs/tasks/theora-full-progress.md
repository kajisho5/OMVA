# Theora decoder

Based on main c796241. This adds a standalone packet decoder and an Ogg Theora example. The example imports the new module by path. No program, shared file or earlier branch was changed.

## Implementation

- Read identification, user comments and setup. Compute all 384 quantizers, decode the 80 full prefix trees and apply filter limits. Retain rate, aspect, color space, picture offsets, metadata and recoverable comment truncation.
- Decode all three pixel formats, partial superblocks, coded runs, mode alphabets, vector history, four-vector chroma, block quantizers, coefficient tokens, run lengths and DC prediction. Reconstruct using the specified signed intermediate precision, DC shortcut, integer IDCT, intra and motion predictors and ordered loop filter. Keep full previous and golden pictures.
- Output top-down planar Y, Cb, Cr. Keep both edge samples when odd offsets straddle chroma pairs. The example accepts decode for displayed pixels, coded for complete frames or check for packet and timing diagnostics. Support empty packets, both granule origins, grouped and chained streams, continued packets, reserved headers and non-video companion streams.

## Verification

- On Linux, cargo test passed 1,095 tests. cargo clippy, cargo clippy --example theora_full, cargo test --example theora_full (16 tests) and python3 .claude/skills/verify/check.py theora-full passed. FFmpeg n9.1-7-gb19b76de55-20261130 was used as a separate comparison.
- Independently packed single-symbol EOB trees with zero residuals gave the predicted constant 128 on every plane in nine frames. Checked both granule origins, repeated pictures, all sampling formats and two streams followed by a third. Six generated moving signals at two qualities and all three formats matched through 144 frames. A separate 27-stream sweep varied frame sizes and quality over 810 presentations.
- Rejected 2,796 distinct damaged files including 2,048 invalid first-frame headers with recalculated valid Ogg checksums, proper prefixes, bit errors, invalid granules, short packets and missing initial references.
- Ten scratch reconstruction faults were detected by tests for signed transform truncation, DC bias, DC-only threshold, zigzag placement, column rounding, quarter-sample motion precision, half-pixel rounding, filter taper, duplicate filtering and swapped edge order. Header tests also caught 15 faults including incorrect byte order, interpolation, quantizer bounds and Huffman direction. Two initially escaped (385 matrices and an overly deep tree). Added diagnostic and bit-position checks and reran them. No mutations retained.

## Xiph test directory

Every one of the 16 Ogg videos available in the directory was exercised. All 19 logical video streams matched through the last picture, totaling 4,304 displayed frames and 2,073,036,672 bytes. No expected hashes were supplied with the directory. OMVA read the original files. For comparison each logical video was isolated, its identification crop expanded to the coded rectangle and the page CRC recalculated. FFmpeg decoded those full planes. An independent crop used floor for each near edge and ceiling for the far edge per §4.4.4. This preserves the two boundary samples for the 322×242 picture at (7,7). Of the displays, 3,596 used FFmpeg pixels and 708 empty packets used the preceding display per §7.11.

| File in directory order by name | Frames | Empty packets | Differing displays |
|---|---:|---:|---:|
| 0byteframes.ogv | 250 | 226 | 0 |
| 320x240.ogg | 120 | 0 | 0 |
| 320x240.ogv | 131 | 0 | 0 |
| 320x240.skeleton+cmml.ogv | 120 | 0 | 0 |
| 322x242_not-divisible-by-sixteen-framesize.ogg | 120 | 0 | 0 |
| chained_streams.ogg | 120 | 0 | 0 |
| chained_streams.ogg | 120 | 0 | 0 |
| chained_streams.ogg | 714 | 0 | 0 |
| chroma_siting_test.ogv | 20 | 19 | 0 |
| ducks_take_off_444_720p25.ogg | 250 | 0 | 0 |
| mobile_itu601_i_422.ogg | 94 | 0 | 0 |
| multi2.ogg | 30 | 0 | 0 |
| multi2.ogg | 5 | 0 | 0 |
| offset_test.ogv | 10 | 0 | 0 |
| pixel_aspect_ratio.ogg | 714 | 0 | 0 |
| sign_irene_cif-3qi-b.ogg | 540 | 0 | 0 |
| stockholm-vfr.ogg | 597 | 463 | 0 |
| theora_big_pages_01.ogv | 300 | 0 | 0 |
| videotestsrc-720x576-16-15.ogg | 49 | 0 | 0 |

## Limits and outstanding checks

The comparison covers YCbCr decoding, without RGB conversion, playback, seeking or audio decoding. No macOS or Windows run. The Xiph corpus was a separate experiment and no media files were committed. This comparison cannot establish correctness for every possible codebook or malformed packet. The example requires a final video EOS and accepts unknown page positions on old files when packet count still determines time. Limits include 32 Mi coded samples per frame, 64 MiB per Ogg video packet, 65,536 complete comment fields, 32 concurrent video streams and a 160 MiB budget for retained stream data.

## References

- https://www.theora.org/doc/Theora.pdf Xiph.Org June 2017, chapters 2–7 and Appendix A
- https://www.rfc-editor.org/rfc/rfc3533.html sections 5–6
- https://wiki.xiph.org/TheoraTestsuite
- https://media.xiph.org/video/tests/theora/
