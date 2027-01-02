# APV

RFC 9924 raw framing, 422-10 single primary, one tile, default matrices,
coefficient-domain encoder and decoder. Neutral frames reconstruct to 512.
Section 6.3.1 references the block origin for every coefficient. No matching
errata found. Nonzero pixel reconstruction and arbitrary pixel encoding
remain unsupported pending clarification.

Linux cargo clippy and python3 tests/apv/run_tests.py passed. The 256 by 128
neutral AU decoded with ffmpeg 9.1 to 65536 samples of 512. Altered depth,
initial DC adaptation and differential sign all failed. No other profile,
multitile, custom matrix, metadata, level rate validation or OS comparison.
