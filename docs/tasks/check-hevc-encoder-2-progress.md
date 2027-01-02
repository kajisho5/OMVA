# Interoperability check of #274 at 4e04b27

Run python3 tests/check-hevc-encoder-2/run_tests.py /path/to/target/release/examples using the encoder and decoder built from the PR. Checked Linux and pinned FFmpeg 9.1. No implementation changes. [Bitstream reference](https://www.itu.int/rec/T-REC-H.265-202601-I/en).

* Generated moving stripes and component ramps in 8 and 10-bit 4:2:0, including 68×50 and 98×70, and a 259-picture 32×32 sequence spanning the 256-picture reset. Used lossless and temporal mode at 20 and 49, including quantizer capping. The 9- and 10-picture cases exercise paired pictures with and without a final unpaired input.
* All 18 streams and 1,668 output pictures compared equal between the two decoders down to component order, low bits and display order. The six lossless runs (556 pictures) also matched their source samples exactly.
* Detected a missing sample, frame rotation, exchanged chroma planes, changed low bits, reversed word endianness and a one-word displacement. Refused 2,048 distinct partial 64×48 10-bit pictures without creating an output.
* This check does not establish a file size ratio or cover other chroma grids, rate targeting or cross-platform portability. The measured compression limits in #274 still apply.
