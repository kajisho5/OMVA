# MPEG-2 video encoder

Based on 11a58863, with check-mpeg2-encoder 44903d30 merged. Preserve
the original aligned SD API and add a configurable frame-picture encoder.
H.262 (02/2000) tables 6-4, 8-11 through 8-14, Annexes B and C are the
basis. Both High levels permit up to 62668800 luminance samples per
second, so 1080p60 exceeds the defined levels. Exercise high frame
rates separately at 720p.

Stream now writes Main 4:2:0 or 4:2:2, progressive or top/bottom first.
It extends non-aligned pictures, searches half-sample frame and field
predictions and reorders B pictures. Annex C is checked from the emitted
bytes with integer arithmetic. A separate rational calculation in the
acceptance test reads picture start offsets and vbv_delay back.

Known opposite-motion fields passed all 48 combinations of eight rates,
two profiles and three scan orders. Another 200 generated sequences
including odd 4:2:2 heights decoded through FFmpeg 9.1 without errors
or output-length mismatches. Clippy passed. Full tests and the rate
comparison are in progress.

Draft PR #237. Linux cargo test passed 772 tests with zero ignored.
cargo clippy passed and check.py full-mpeg2-encoder mpeg2-encoder
passed both components. The tests used CARGO_PROFILE_DEV_DEBUG=0.
Debug and optimized encodes matched for another 160 frames. No macOS
or Windows run. Eight separate faults (profile, rate code, delay,
motion sign, field selection, DCT type, temporal reference and buffer
size) all failed with the unmodified control passing.

At matched pooled YUV PSNR the ratios to FFmpeg 9.1 mpeg2video were
1.034 and 0.927 for Main 1080p and 1080i and 1.011 and 0.939 for 4:2:2.
The rational Annex C checks passed for VBR and CBR in all four cases.
Both rate modes rejected an artificially reduced 16384-bit buffer.
