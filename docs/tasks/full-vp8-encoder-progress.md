# Full VP8 encoder

Started on 11a58863, merged check-vp8-encoder 75af9d85. Keep the existing
DC-only API and its bitstream tests intact. Building a stateful encoder
from RFC 6386 sections 9 through 19. Verify reconstructed reference frames
against FFmpeg 9.1 before using decoded PSNR for size comparisons.

Implemented version 1 I/P encoding with quarter-sample luma, bilinear
prediction, 16x16 and four 8x8 motion regions, adaptive coefficient
probabilities, transform quantization, simple filter selection and rate
feedback. The full_vp8_encoder example reads planar 4:2:0 from stdin and
writes IVF. The original preview bitstream still has separate regression tests.

FFmpeg 9.1 revealed two defects during reconstruction checks. The small
motion tree needs depth-first probability indices. Explicit motion deltas
near the picture edge must use a clamped predictor even when the neighboring
subblock vectors are left intact. The second correction removed all ten
mismatches across 64 deterministic five-frame test sequences. A 95x210
fixture at index 3 with filter level 46 exercises the right edge.
The full suite, mutations and matched-quality tests are in progress.

Draft PR #232. On 30 testsrc2 frames per size, the payload size ratios
against PSNR-matched libvpx were 1.149 at 720p and 1.160 at 1080p.
Against the smaller of the two bracketing files they were 1.191 and
1.193. Both FFmpeg 9.1 decoders agreed with the encoder reconstruction
for those sequences, all 64 edge sequences and a four-frame sweep at
each of the 128 quantizer indices covering all 64 loop levels. In
120-frame runs the average rates were 351782 and 705576 bits/s for
350000 and 700000. Debug and optimized packets matched on 128 more
frames on Linux. macOS and Windows have not been run.

The unmodified control passed. Eight mutations failed the picture check:
scan order, coefficient sign, inverse Walsh rounding, motion sign, short
vector tree order, partition choice, filter limit and predictor clamping.

Linux verification complete. CARGO_PROFILE_DEV_DEBUG=0 cargo test
passed 773 tests with no failures or ignores. cargo clippy passed.
CARGO_PROFILE_DEV_DEBUG=0 python3 .claude/skills/verify/check.py
full-vp8-encoder vp8-encoder passed both components. Additional
15-frame diagonal pans with a fixed noise field gave matched ratios
of 1.052 and 0.977 at 720p and 1080p respectively.
