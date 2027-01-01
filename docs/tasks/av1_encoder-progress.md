# AV1 encoder progress

## Stage 1 — temporal units and adaptive symbols

The Rust encoder emits a temporal delimiter, sequence header and shown lossless key frame. It codes square partitions including forced edge splits, skip, DC modes and adaptive range symbols. The example writes IVF at 24 fps. Source: [AV1 Bitstream & Decoding Process Specification](https://github.com/AOMediaCodec/av1-spec/tree/5e04f3f75e73a5898d7616c47c52f032144b8f80), syntax, semantics, parsing, additional tables and Annex A. Initial distributions were extracted by script from the normative tables.

Three standalone Rust tests passed. Both OMVA and ffmpeg 9.1 decoded all 22 neutral 8-bit 4:2:0 pictures exactly at 11 sizes from 1x1 to 3840x2160 including 63x75. That case exposed a second carry into a pending byte, now covered by the carry test. This stage rejects non-neutral samples.

## Stage 2 — lossless 4:2:0 pictures

Reverse the lifting steps of the normative 4x4 inverse Walsh-Hadamard transform, predict DC from each available set of four edge samples, then code the last position, reverse-scan levels, signs and Golomb tails. Use the lossless default tables and separate level and sign histories for each plane. Replicate the last row and column up to the coded grid.

Four Rust tests passed. A scratch script encoded four pictures per geometry (zero, maximum, seeded random bytes, ramp) at 1x1, 3x5, 8x8, 16x16, 32x24, 63x75, 75x63, 67x67, 127x128, 211x345 and 512x256. OMVA and ffmpeg 9.1 both reproduced every byte of all 44 pictures.

## Next

Extend to monochrome, other subsampling and bit depths, then test hostile inputs and measure speed.
