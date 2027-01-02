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
