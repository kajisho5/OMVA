# Scopes

Implemented fixed 256 by 256 RGB8 waveform, vectorscope, luma histogram,
CIE xy scatter, PCM waveform, rectangular-window spectrogram, stereo phase
and sample peak displays. Run python3 tests/scopes/run_tests.py or redirect
cargo run --example scopes to a PPM file. The example checks odd grids and
all depths, and the Python test checks every byte of a 12 kHz tone raster.

Temporary changes to the CIE numerator, right phase channel and DFT frequency
each failed the corresponding test. Linux only. The CIE plot has no spectral
locus overlay. Video input is full-range with sRGB transfer and 709 matrix.
Audio input is interleaved i16. No CLI integration.
