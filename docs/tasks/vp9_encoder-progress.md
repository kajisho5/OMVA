# VP9 encoder progress

## Stage 1 — frame headers, Boolean partitions and key frames

From codex/vp9-decoder at d6c2292. Source: [WebM VP9 Bitstream & Decoding Process Specification v0.7](https://storage.googleapis.com/downloads.webmproject.org/docs/vp9/vp9-bitstream-specification-v0.7-20170222-draft.pdf), §§6, 7, 9 and 10. Scripted table extraction from the text. The conditions in §9.3.2 for partition table selection appear reversed. Use the fixed key-frame table for key frames as in the earlier conformance tests. The example writes IVF at 24 fps and accepts WIDTH HEIGHT DEPTH SAMPLING in.yuv out.ivf, where 1 through 4 mean 4:2:0, 4:2:2, 4:4:4 and 4:4:0. Assumes full-range BT.709.

Three Rust tests passed. OMVA and ffmpeg 9.1 returned the input bytes for 22 neutral 8-bit 4:2:0 pictures at 11 sizes (1x1 to 3840x2160), plus all 12 combinations of depth and sampling at 63x75. This stage rejects other sample values.

## Stage 2 — lossless residuals

Use the inverse of the lifting operations in §8.7.1.10, 4x4 DC prediction, the default scan, energy classes and context selection in §§6.4 and 9.3, category probabilities and sign bits. Tables were extracted from the text with a script. All wide samples are range checked. The lossless lifting and DC arithmetic coincide with those in the AV1 encoder.

Six unit tests passed. A scratch driver fed 48 streams to OMVA and ffmpeg 9.1, four geometries (1x1, 7x9, 63x75, 135x67), three depths (8, 10, 12) and four sampling formats (4:2:0, 4:2:2, 4:4:4, 4:4:0). All 192 zero, maximum, random and neutral pictures reproduced the raw bytes through each decoder.

## Next

Add redisplay of repeated pictures, then hostile input checks, fault tests and timing comparisons.
