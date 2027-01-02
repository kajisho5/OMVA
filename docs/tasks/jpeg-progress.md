# jpeg progress

## Stage 1 — image and scan coding

From ITU-T T.81 (1992), Annexes A, B, C, E, F, G and K, https://www.w3.org/Graphics/JPEG/itu-t81.pdf. Implemented sampling, marker and table handling, restart intervals, Huffman entropy coding, successive approximation on decode and fixed-point transforms. The quality scale keeps K.1 at 50 and reaches unit steps at 100. The elementary Motion JPEG reader can reuse prior frames' tables.

Use jpeg_encode RAW OUTPUT WIDTH HEIGHT gray|yuvj420p|yuvj422p|yuvj444p QUALITY baseline|progressive and jpeg_decode INPUT RAW. Each writes a new file. The raw frame size limit in the encoder example is 256 MiB.

All 18 focused tests passed with overflow checks. On 480 generated blocks, 30,720 forward coefficients and 30,720 restored samples agreed with direct 85-digit formula evaluation. The integration cases ran with standalone optimized builds and ffmpeg 9.1. For 32 Rust streams (96 frames) and nine ffmpeg streams (36 frames) every sample was within one of ffmpeg. Both decoders produced identical baseline and progressive results within each decoder. IDCT rounding differs across decoders, e.g. a Q00 of 255 and DC of −4 restore 0.5, rounded to 1 here and 0 by ffmpeg. Three malformed inputs failed as expected. The ITU T.83 test diskettes require paid access and were unavailable.

## Next

Finish robustness, repository and timing checks.
