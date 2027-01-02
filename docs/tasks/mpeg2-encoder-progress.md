# H.262 encoder

Implemented 8-bit 422 Profile at Main Level, I/P/B reordering, co-located
prediction for repeated pictures, intra DC and AC transform coding, field DCT,
constant picture budgets with stuffing and capped variable rate. Requires 25 Hz,
16-aligned dimensions up to 720x576 and 32-line alignment for interlace.

Linux cargo clippy and python3 tests/mpeg2-encoder/run_tests.py passed.
Mutating profile, temporal reference and rate divisor failed. Pinned ffmpeg
9.1 returned exact known planes in four modes and peak ramp error 1.
No general motion search, formal VBV verification or cross-system check.
