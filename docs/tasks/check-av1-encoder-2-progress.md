# Interoperability check of #275 at a76e36f

Run python3 tests/check-av1-encoder-2/run_tests.py /path/to/target/release/examples using the encoder and decoder built from the PR. Checked Linux and pinned FFmpeg 9.1. No implementation changes. [Bitstream reference](https://github.com/AOMediaCodec/av1-spec/tree/5e04f3f75e73a5898d7616c47c52f032144b8f80).

* Generated moving stripes and component ramps in 8 and 10-bit 4:2:0, including 67×49 and 97×71, and a 259-picture 32×32 sequence spanning the 256-picture reset. Used lossless and temporal mode at 32 and 248, including quantizer capping. The 9- and 10-picture cases exercise paired pictures with and without a final unpaired input.
* All 18 streams and 1,668 output pictures compared equal between the two decoders down to component order, low bits and display order. The six lossless runs (556 pictures) also matched their source samples exactly.
* Detected a missing sample, frame rotation, exchanged chroma planes, changed low bits, reversed word endianness and a one-word displacement. Refused 2,048 distinct partial 64×48 10-bit pictures without creating an output.
* This check does not establish a file size ratio or cover other chroma grids, rate targeting or cross-platform portability. The measured compression limits in #275 still apply.

Rechecked the same suite after palette support at 9261952. All 1,668 pictures still matched and the six planted changes and 2,048 truncations were detected. The additional screen.py suite in #275 checked 150 decoded pictures with the new mode.
