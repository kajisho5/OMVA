# AV1 encoder progress

## Stage 1 — temporal units and adaptive symbols

The Rust encoder emits a temporal delimiter, sequence header and shown lossless key frame. It codes square partitions including forced edge splits, skip, DC modes and adaptive range symbols. The example writes IVF at 24 fps. Source: [AV1 Bitstream & Decoding Process Specification](https://github.com/AOMediaCodec/av1-spec/tree/5e04f3f75e73a5898d7616c47c52f032144b8f80), syntax, semantics, parsing, additional tables and Annex A. Initial distributions were extracted by script from the normative tables.

Three standalone Rust tests passed. Both OMVA and ffmpeg 9.1 decoded all 22 neutral 8-bit 4:2:0 pictures exactly at 11 sizes from 1x1 to 3840x2160 including 63x75. That case exposed a second carry into a pending byte, now covered by the carry test. This stage rejects non-neutral samples.

## Next

Add lossless residual coding and verify textured pictures through both decoders.
