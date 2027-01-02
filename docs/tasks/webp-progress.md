# webp progress

## Stage 1 — RFC 9649

Read RIFF, VP8X, ANIM, ANMF, ALPH, VP8 and VP8L. Reuse the existing VP8 public decoder, recover filtered alpha, decode the lossless transform chain, entropy groups, prefix codes, color cache and overlapping copies. Compose straight RGBA frames using linear sRGB (CSS Color 4), clip disposal to the last rectangle and retain loop counts and durations. Write VP8L with palette packing, green subtraction, prediction, LZ77 and canonical codes. Examples read and write consecutive RGBA canvases.

In an optimized standalone build with overflow checks, 13 focused tests passed. The generated comparison with FFmpeg 9.1 passed 81 still and four animated streams, including dual decoding of writer outputs. Additional standalone checks passed on 84 FFmpeg lossless payloads and 105 writer cases including hidden RGB.

## Next

Measure speed, exercise hostile input, verify independent failures and run repository checks.
